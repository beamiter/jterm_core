//! Bounded direct Kitty images at the active screen's cursor.

use super::{parse_command, Action, Assembled, Assembler, Caps, Command, Error, Format, Step};
use crate::terminal::{InlineRaster, PlacedInlineImage, PreparedInlineImage, Terminal};
use std::sync::{Arc, Weak};

const RETAINED_BYTES: usize = 4 * 1024 * 1024;
const ENCODED_BYTES: usize = 4 * RETAINED_BYTES.div_ceil(3);
const MAX_RESOURCES: usize = 32;
const CAPS: Caps = Caps {
    max_encoded_bytes: ENCODED_BYTES,
    max_decoded_bytes: RETAINED_BYTES,
    max_dimension: 4096,
    max_control_bytes: super::MAX_CONTROL_BYTES,
    max_pending_bytes: ENCODED_BYTES,
};

pub type PngDecoder = fn(&[u8], u32, u32) -> Option<Vec<u8>>;

pub(crate) struct InlineGraphics {
    assembler: Assembler,
    pending: Option<Transfer>,
    retained: Vec<RetainedImage>,
    decode_png: PngDecoder,
    cell_pixels: (u16, u16),
}

struct RetainedImage {
    client_id: Option<u32>,
    alternate: bool,
    placement: Option<PlacedInlineImage>,
    raster: Weak<InlineRaster>,
    uploaded: Option<Arc<InlineRaster>>,
    bytes: usize,
}

#[derive(Clone, Copy, Default)]
struct Reply {
    id: Option<u32>,
    number: Option<u32>,
    quiet: u8,
}

impl Reply {
    // The full parser can reject an unsupported control before reaching i=.
    // Echo only numeric fields from the bounded header, never arbitrary bytes.
    fn scan(payload: &[u8]) -> Self {
        let control = payload[1..]
            .split(|&byte| byte == b';')
            .next()
            .unwrap_or_default();
        let mut reply = Self::default();
        if control.len() > CAPS.max_control_bytes {
            return reply;
        }
        if let Ok(control) = std::str::from_utf8(control) {
            for (key, value) in control.split(',').filter_map(|pair| pair.split_once('=')) {
                match key {
                    "i" => reply.id = super::parse_u32(value).ok(),
                    "I" => reply.number = super::parse_u32(value).ok(),
                    "q" => reply.quiet = value.parse::<u8>().unwrap_or_default().min(2),
                    _ => {}
                }
            }
        }
        reply
    }

    fn send(self, outcome: Result<(), Error>) -> Option<String> {
        if self.quiet == 2 || (self.quiet == 1 && outcome.is_ok()) {
            return None;
        }
        let identity = match (self.id, self.number) {
            (Some(id), None) => format!("i={id}"),
            (None, Some(number)) => format!("I={number}"),
            _ => return None,
        };
        let status = match outcome {
            Ok(()) => "OK",
            Err(Error::Invalid(_)) => "EINVAL:invalid image transfer",
            Err(Error::TooLarge) => "ENOSPC:image resource limit",
            Err(Error::NotSupported(_)) => "ENOTSUP:unsupported image operation",
        };
        Some(format!("\x1b_G{identity};{status}\x1b\\"))
    }
}

struct Transfer {
    reply: Reply,
    action: Action,
    placement: Option<Placement>,
}

struct Placement {
    columns: Option<u32>,
    rows: Option<u32>,
    moves_cursor: bool,
}

impl Placement {
    fn parse(command: &Command<'_>) -> Result<Self, Error> {
        for key in ["x", "y", "w", "h", "X", "Y", "p"] {
            if command.u32_value(key)?.unwrap_or_default() != 0 {
                return Err(Error::NotSupported("offset, crop or placement ID"));
            }
        }
        if command.i32_value("z")?.unwrap_or_default() != 0 || command.number.is_some() {
            return Err(Error::NotSupported("layer or image number"));
        }
        let moves_cursor = match command.get("C") {
            None | Some("0") => true,
            Some("1") => false,
            _ => return Err(Error::Invalid("cursor policy")),
        };
        Ok(Self {
            columns: command.u32_value("c")?.filter(|&size| size != 0),
            rows: command.u32_value("r")?.filter(|&size| size != 0),
            moves_cursor,
        })
    }

    fn dimension(&self, pixels: (u32, u32), cell: (u16, u16)) -> Result<(u16, u16), Error> {
        let (width, height) = (u64::from(pixels.0), u64::from(pixels.1));
        let (cell_width, cell_height) = (u64::from(cell.0), u64::from(cell.1));
        let (cols, rows) = match self.columns.map(u64::from).zip(self.rows.map(u64::from)) {
            Some(size) => size,
            None => match (self.columns, self.rows) {
                (Some(cols), _) => {
                    let cols = u64::from(cols);
                    (
                        cols,
                        (cols * cell_width * height).div_ceil(width * cell_height),
                    )
                }
                (_, Some(rows)) => {
                    let rows = u64::from(rows);
                    (
                        (rows * cell_height * width).div_ceil(height * cell_width),
                        rows,
                    )
                }
                _ => (width.div_ceil(cell_width), height.div_ceil(cell_height)),
            },
        };
        Ok((
            cols.try_into().map_err(|_| Error::TooLarge)?,
            rows.try_into().map_err(|_| Error::TooLarge)?,
        ))
    }
}

impl InlineGraphics {
    pub(crate) fn new(cell_pixels: (u16, u16), decode_png: PngDecoder) -> Self {
        Self {
            assembler: Assembler::new(CAPS),
            pending: None,
            retained: Vec::new(),
            decode_png,
            cell_pixels: (cell_pixels.0.max(1), cell_pixels.1.max(1)),
        }
    }

    pub(crate) fn cancel(&mut self) {
        self.assembler.reset();
        self.pending = None;
    }

    pub(crate) fn forget_uploads(&mut self, alternate_only: bool) {
        self.cancel();
        for image in &mut self.retained {
            if !alternate_only || image.alternate {
                image.client_id = None;
                image.uploaded = None;
            }
        }
        self.retained
            .retain(|image| image.raster.strong_count() != 0);
    }

    pub(crate) fn apply(
        &mut self,
        terminal: &mut Terminal,
        cursor: (usize, usize),
        payload: &[u8],
    ) -> Option<String> {
        let command = match parse_command(payload, &CAPS) {
            Ok(command) => command,
            Err(error) => {
                self.cancel();
                return Reply::scan(payload).send(Err(error));
            }
        };
        let reply = Reply {
            id: command.id,
            number: command.number,
            quiet: command.quiet,
        };
        let (chunk, transfer) = if command.is_continuation() {
            let mut transfer = self.pending.take()?;
            if command.quiet_specified {
                transfer.reply.quiet = command.quiet;
            }
            (self.assembler.continue_transfer(&command), transfer)
        } else {
            self.cancel();
            let placement = match command.action {
                Action::Display => match Placement::parse(&command) {
                    Ok(placement) => Some(placement),
                    Err(error) => return reply.send(Err(error)),
                },
                Action::Query if !command.more => None,
                Action::Transmit if command.id.is_some_and(|id| id != 0) => None,
                Action::Placement | Action::Delete => {
                    return reply.send(self.edit_placement(terminal, cursor, &command));
                }
                _ => return reply.send(Err(Error::NotSupported("action"))),
            };
            (
                self.assembler.begin_transfer(&command),
                Transfer {
                    reply,
                    action: command.action,
                    placement,
                },
            )
        };
        match chunk {
            Ok(Step::NeedMore) => {
                self.pending = Some(transfer);
                None
            }
            Ok(Step::Ready(assembled)) => transfer
                .reply
                .send(self.complete(terminal, cursor, transfer, assembled)),
            Err(error) => transfer.reply.send(Err(error)),
            Ok(_) => unreachable!("the transfer either buffers or completes"),
        }
    }

    fn complete(
        &mut self,
        terminal: &mut Terminal,
        cursor: (usize, usize),
        transfer: Transfer,
        assembled: Assembled,
    ) -> Result<(), Error> {
        let (width, height) = assembled.declared.ok_or(Error::Invalid("dimensions"))?;
        let bytes = width as usize * height as usize * 4;
        let client_id = transfer.reply.id.filter(|&id| id != 0);
        let alternate = terminal.alternate_screen_active();
        let replacing = client_id.map(|id| (id, alternate));
        let reservation = transfer
            .placement
            .map(|placement| self.reserve(terminal, cursor, (width, height), &placement))
            .transpose()?;
        if transfer.action != Action::Query {
            self.admit(bytes, replacing)?;
        }
        let rgba = match assembled.format {
            Format::Png => (self.decode_png)(&assembled.bytes, width, height)
                .ok_or(Error::Invalid("PNG data"))?,
            _ => assembled.into_rgba8()?.0,
        };
        let raster = InlineRaster::new(width, height, rgba).ok_or(Error::Invalid("RGBA size"))?;
        if transfer.action == Action::Query {
            return Ok(());
        }
        let raster = Arc::new(raster);
        let placement = reservation
            .map(|reservation| Self::place(terminal, reservation, Arc::clone(&raster)))
            .transpose()?;
        // Clients can retransmit an ID after a repaint. Retire its old
        // placements only once the replacement has been decoded and placed.
        // Any published frame still holding the old raster keeps it charged.
        if let Some(index) = replacing.and_then(|(id, plane)| self.find(id, plane)) {
            let previous = &mut self.retained[index];
            if let Some(placement) = previous.placement.take() {
                terminal.remove_graphics_placement(&placement);
            }
            previous.client_id = None;
            previous.uploaded = None;
        }
        self.retained.push(RetainedImage {
            client_id,
            alternate,
            placement,
            raster: Arc::downgrade(&raster),
            uploaded: client_id.map(|_| raster),
            bytes,
        });
        Ok(())
    }

    fn reserve(
        &self,
        terminal: &Terminal,
        cursor: (usize, usize),
        pixels: (u32, u32),
        placement: &Placement,
    ) -> Result<PreparedInlineImage, Error> {
        let cell_pixels = terminal.measured_cell_pixels().unwrap_or(self.cell_pixels);
        let (columns, rows) = placement.dimension(pixels, cell_pixels)?;
        terminal
            .prepare_graphics_placement(cursor, columns, rows, placement.moves_cursor)
            .ok_or(Error::NotSupported("viewport placement"))
    }

    fn place(
        terminal: &mut Terminal,
        reservation: PreparedInlineImage,
        raster: Arc<InlineRaster>,
    ) -> Result<PlacedInlineImage, Error> {
        terminal
            .place_inline_raster(reservation, raster)
            .ok_or(Error::NotSupported("viewport placement"))
    }

    fn find(&self, id: u32, alternate: bool) -> Option<usize> {
        self.retained
            .iter()
            .position(|image| image.client_id == Some(id) && image.alternate == alternate)
    }

    fn admit(&mut self, bytes: usize, replacing: Option<(u32, bool)>) -> Result<(), Error> {
        self.retained
            .retain(|image| image.raster.strong_count() != 0);
        let mut retained_bytes = self.retained.iter().map(|image| image.bytes).sum::<usize>();
        // A client can keep uploaded pixels for a later placement. Reclaim
        // unplaced uploads under pressure; frames that still own pixels
        // continue to count against the budget.
        while self.retained.len() >= MAX_RESOURCES || bytes > RETAINED_BYTES - retained_bytes {
            let Some(index) = self.retained.iter().position(|image| {
                image.uploaded.is_some()
                    && image.raster.strong_count() == 1
                    && replacing.is_none_or(|(id, alternate)| {
                        image.client_id != Some(id) || image.alternate != alternate
                    })
            }) else {
                return Err(Error::TooLarge);
            };
            retained_bytes -= self.retained.remove(index).bytes;
        }
        Ok(())
    }

    fn edit_placement(
        &mut self,
        terminal: &mut Terminal,
        cursor: (usize, usize),
        command: &Command<'_>,
    ) -> Result<(), Error> {
        command.require_direct_transport()?;
        if command.more || !command.payload_b64.is_empty() {
            return Err(Error::Invalid("placement data"));
        }
        let id = command
            .id
            .filter(|&id| id != 0)
            .ok_or(Error::NotSupported("placement without an image ID"))?;
        let index = self.find(id, terminal.alternate_screen_active());
        match command.action {
            Action::Delete => {
                let delete_pixels = match command.get("d") {
                    Some("i") => false,
                    Some("I") => true,
                    _ => return Err(Error::NotSupported("delete selector")),
                };
                if let Some(index) = index {
                    let image = &mut self.retained[index];
                    if let Some(placement) = image.placement.take() {
                        terminal.remove_graphics_placement(&placement);
                    }
                    if delete_pixels {
                        image.client_id = None;
                        image.uploaded = None;
                    }
                }
            }
            Action::Placement => {
                let index = index.ok_or(Error::Invalid("unknown image ID"))?;
                let placement = Placement::parse(command)?;
                let raster = self.retained[index]
                    .raster
                    .upgrade()
                    .ok_or(Error::Invalid("unknown image ID"))?;
                let reservation = self.reserve(
                    terminal,
                    cursor,
                    (raster.width(), raster.height()),
                    &placement,
                )?;
                let image = &mut self.retained[index];
                if let Some(previous) = image.placement.take() {
                    terminal.remove_graphics_placement(&previous);
                }
                image.placement = Some(Self::place(terminal, reservation, raster)?);
            }
            _ => unreachable!("only placement and deletion edit an existing image"),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::Limits;

    fn terminal() -> Terminal {
        let mut terminal = Terminal::new(5, 80).unwrap();
        terminal.enable_inline_graphics((12, 24), |_, _, _| None);
        terminal
    }

    #[test]
    fn implicit_image_placement_uses_the_reported_physical_cell() {
        use crate::native_window_ops::NativeWindowPixels;

        let mut terminal = terminal();
        terminal.enable_device_answers();
        let data = "////".repeat(24 * 48);
        let place = |terminal: &mut Terminal, row, column, id, size: &str| {
            let packet = format!(
                "\x1b[{row};{column}H\x1b_Ga=T,i={id},s=24,v=48,f=24,C=1{size};{data}\x1b\\"
            );
            assert_eq!(
                terminal.feed(packet.as_bytes()).unwrap(),
                format!("\x1b_Gi={id};OK\x1b\\").as_bytes()
            );
        };
        let check_size = |terminal: &Terminal, row, column, columns, rows| {
            let frame = terminal.frame().unwrap();
            let (_, image, _) = frame
                .inline_images(row)
                .find(|(at, _, _)| *at == column)
                .unwrap();
            assert_eq!((image.columns(), image.rows()), (columns, rows));
            image.id()
        };

        let viewport = NativeWindowPixels::Viewport {
            width: 1920,
            height: 240,
        };
        terminal.set_window_pixels(5, 80, viewport).unwrap();
        assert_eq!(terminal.feed(b"\x1b[16t").unwrap(), b"\x1b[6;48;24t");
        place(&mut terminal, 1, 1, 51, "");
        let first = check_size(&terminal, 0, 0, 1, 1);

        let viewport = NativeWindowPixels::Viewport {
            width: 960,
            height: 120,
        };
        terminal.set_window_pixels(5, 80, viewport).unwrap();
        assert_eq!(check_size(&terminal, 0, 0, 1, 1), first);
        place(&mut terminal, 3, 5, 52, "");
        check_size(&terminal, 2, 4, 2, 2);

        let resized = NativeWindowPixels::Viewport {
            width: 2016,
            height: 288,
        };
        terminal
            .resize_with_window_pixels(6, 84, Some(resized), || Ok(()))
            .unwrap();
        assert_eq!(check_size(&terminal, 0, 0, 1, 1), first);
        place(&mut terminal, 3, 9, 53, "");
        check_size(&terminal, 2, 8, 1, 1);
        place(&mut terminal, 3, 13, 54, ",c=2,r=2");
        check_size(&terminal, 2, 12, 2, 2);

        terminal.resize(7, 85).unwrap();
        assert_eq!(check_size(&terminal, 0, 0, 1, 1), first);
        place(&mut terminal, 3, 17, 55, "");
        check_size(&terminal, 2, 16, 2, 2);
    }

    #[test]
    fn split_upload_and_queries_follow_the_same_output_order() {
        let mut terminal = terminal();
        let base = terminal.frame().unwrap();
        assert!(terminal
            .feed(b"\x1b_Ga=T,i=41,s=1,v=2,c=2,r=2,m=1;/wAA\x1b\\")
            .unwrap()
            .is_empty());
        let reply = terminal
            .feed(b"A\x1b[3;2H\x1b_Gm=0;/wD/AP8=\x1b\\\x1b[6n")
            .unwrap();
        assert_eq!(reply, b"\x1b_Gi=41;OK\x1b\\\x1b[4;4R");
        let frame = terminal.frame().unwrap();
        assert_eq!(frame.rows()[0].cells[0].character, 'A');
        let (column, image, slice) = frame.inline_images(2).next().unwrap();
        assert_eq!((column, slice, image.columns(), image.rows()), (1, 0, 2, 2));
        let raster = image.raster().unwrap();
        assert_eq!((raster.width(), raster.height()), (1, 2));
        assert_eq!(raster.rgba(), &[255, 0, 0, 255, 0, 255, 0, 255]);
        let (_, lower, slice) = frame.inline_images(3).next().unwrap();
        assert_eq!((lower.id(), slice), (image.id(), 1));
        let limits = Limits {
            max_rows: 5,
            max_cols: 80,
            max_cells: 400,
        };
        assert_eq!(
            base.apply(&base.delta_to(&frame).unwrap(), limits),
            Ok(frame.clone())
        );
        terminal.feed(b"\x1b[2J").unwrap();
        let erased = terminal.frame().unwrap();
        assert!(erased.inline_images(2).next().is_none());
        assert_eq!(
            frame.apply(&frame.delta_to(&erased).unwrap(), limits),
            Ok(erased)
        );
    }

    #[test]
    fn retransmitting_an_id_replaces_it_after_validating_new_pixels() {
        let mut terminal = terminal();
        let original = b"\x1b[2;3H\x1b_Ga=T,f=24,i=41,s=1,v=1,c=2,r=2,C=1;/wAA\x1b\\";
        assert_eq!(terminal.feed(original).unwrap(), b"\x1b_Gi=41;OK\x1b\\");
        let old_frame = terminal.frame().unwrap();
        let (column, old_image, _) = old_frame.inline_images(1).next().unwrap();
        assert_eq!(column, 2);
        assert_eq!(old_image.raster().unwrap().rgba(), &[255, 0, 0, 255]);

        let invalid = b"\x1b[3;6H\x1b_Ga=T,f=24,i=41,s=1,v=1,c=2,r=2,C=1;!!!\x1b\\";
        assert_ne!(terminal.feed(invalid).unwrap(), b"\x1b_Gi=41;OK\x1b\\");
        assert_eq!(
            terminal
                .frame()
                .unwrap()
                .inline_images(1)
                .next()
                .unwrap()
                .1
                .id(),
            old_image.id()
        );

        let replacement = b"\x1b_Ga=T,f=24,i=41,s=2,v=1,c=2,r=2,C=1,m=1;AAD/\x1b\\";
        assert!(terminal.feed(replacement).unwrap().is_empty());
        assert!(terminal.frame().unwrap().inline_images(1).next().is_some());
        assert_eq!(
            terminal.feed(b"\x1b_Gm=0;AAD/\x1b\\").unwrap(),
            b"\x1b_Gi=41;OK\x1b\\"
        );
        let frame = terminal.frame().unwrap();
        assert!(frame.inline_images(1).next().is_none());
        let (column, new_image, slice) = frame.inline_images(2).next().unwrap();
        assert_eq!((column, slice), (5, 0));
        assert_ne!(new_image.id(), old_image.id());
        assert_eq!(
            new_image.raster().unwrap().rgba(),
            &[0, 0, 255, 255, 0, 0, 255, 255]
        );
        assert_eq!(old_image.raster().unwrap().rgba(), &[255, 0, 0, 255]);

        assert_eq!(
            terminal
                .feed(b"\x1b_Ga=t,f=24,i=41,s=1,v=1;AP8A\x1b\\")
                .unwrap(),
            b"\x1b_Gi=41;OK\x1b\\"
        );
        assert!(terminal.frame().unwrap().inline_images(2).next().is_none());
        assert_eq!(
            terminal
                .feed(b"\x1b[1;2H\x1b_Ga=p,i=41,C=1;\x1b\\")
                .unwrap(),
            b"\x1b_Gi=41;OK\x1b\\"
        );
        let placed = terminal.frame().unwrap();
        let (column, green, _) = placed.inline_images(0).next().unwrap();
        assert_eq!(column, 1);
        assert_eq!(green.raster().unwrap().rgba(), &[0, 255, 0, 255]);
    }

    #[test]
    fn cancellation_does_not_commit_pending_graphics() {
        let mut terminal = terminal();
        for cancel in [
            b"\x1b_Gm=0;\x18".as_slice(),
            b"\x1bc",
            b"\x1b[?1049h\x1b[?1049l",
        ] {
            terminal
                .feed(b"\x1b_Ga=T,i=2,s=1,v=1,m=1;AAAA\x1b\\")
                .unwrap();
            terminal.feed(cancel).unwrap();
            assert!(terminal.feed(b"\x1b_Gm=0;/w==\x1b\\").unwrap().is_empty());
            assert!(terminal.frame().unwrap().inline_images(0).next().is_none());
        }
        let query = b"\x1b_Ga=q,i=31,s=1,v=1,f=24;AAAA\x1b\\";
        assert_eq!(terminal.feed(query).unwrap(), b"\x1b_Gi=31;OK\x1b\\");
    }

    #[test]
    fn a_positioned_preview_can_move_and_close_in_either_screen() {
        let mut terminal = terminal();
        let display =
            b"\x1b_Ga=T,t=d,f=32,s=1,v=1,c=3,r=2,q=2,i=49408,m=1,C=1;/wAA\x1b\\\x1b_Gm=0;/w==\x1b\\";
        let remove_placement = b"\x1b_Ga=d,d=i,i=49408,q=2;\x1b\\";
        let place = b"\x1b_Ga=p,i=49408,c=3,r=2,C=1,q=2;\x1b\\";
        let delete = b"\x1b_Ga=d,d=I,i=49408,q=2;\x1b\\";
        terminal.feed(b"\x1b[2;40H").unwrap();
        assert!(terminal.feed(display).unwrap().is_empty());
        let primary = terminal.frame().unwrap();
        assert_eq!(primary.inline_images(1).next().unwrap().0, 39);

        terminal.feed(b"\x1b[?1049h").unwrap();
        terminal.feed(b"\x1b[2;55H").unwrap();
        assert!(terminal.feed(display).unwrap().is_empty());
        let placed = terminal.frame().unwrap();
        let (column, image, _) = placed.inline_images(1).next().unwrap();
        assert_eq!(column, 54);
        assert_eq!(image.raster().unwrap().rgba(), &[255, 0, 0, 255]);
        assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[2;55R");

        terminal.feed(remove_placement).unwrap();
        assert!(terminal.frame().unwrap().inline_images(1).next().is_none());
        terminal.feed(b"\x1b[3;62H").unwrap();
        assert!(terminal.feed(place).unwrap().is_empty());
        let moved = terminal.frame().unwrap();
        let (column, image, _) = moved.inline_images(2).next().unwrap();
        assert_eq!(column, 61);
        assert_eq!(image.raster().unwrap().rgba(), &[255, 0, 0, 255]);
        assert!(moved.inline_images(1).next().is_none());

        terminal.feed(delete).unwrap();
        assert!(terminal.feed(place).unwrap().is_empty());
        assert!(terminal.frame().unwrap().inline_images(2).next().is_none());
        terminal.feed(b"\x1b[?1049l").unwrap();
        assert_eq!(
            terminal.frame().unwrap().inline_images(1).next().unwrap().0,
            39
        );
        terminal.feed(delete).unwrap();
        assert!(terminal.frame().unwrap().inline_images(1).next().is_none());
    }

    #[test]
    fn admission_counts_resources_still_owned_by_published_frames() {
        let mut terminal = terminal();
        for column in 1..=MAX_RESOURCES {
            let output =
                format!("\x1b[1;{column}H\x1b_Ga=T,i={column},s=1,v=1,f=24,C=1;AAAA\x1b\\");
            assert_eq!(
                terminal.feed(output.as_bytes()).unwrap(),
                format!("\x1b_Gi={column};OK\x1b\\").as_bytes()
            );
        }
        let held = terminal.frame().unwrap();
        assert_eq!(held.inline_images(0).count(), MAX_RESOURCES);
        terminal.feed(b"\x1b[2J").unwrap();
        assert!(terminal.frame().unwrap().inline_images(0).next().is_none());
        let another = b"\x1b_Ga=T,i=80,s=1,v=1,f=24;AAAA\x1b\\";
        assert!(terminal
            .feed(another)
            .unwrap()
            .starts_with(b"\x1b_Gi=80;ENOSPC:"));
        drop(held);
        assert_eq!(terminal.feed(another).unwrap(), b"\x1b_Gi=80;OK\x1b\\");
    }

    #[test]
    fn large_direct_packet_can_be_partitioned_without_loosening_osc_limits() {
        let mut terminal = terminal();
        let packet = format!(
            "\x1b_Ga=T,i=1,s=48,v=32,c=2,r=2;{}\x1b\\",
            "////".repeat(2048)
        );
        assert!(terminal
            .feed(&packet.as_bytes()[..4200])
            .unwrap()
            .is_empty());
        assert_eq!(
            terminal.feed(&packet.as_bytes()[4200..]).unwrap(),
            b"\x1b_Gi=1;OK\x1b\\"
        );
        assert_eq!(
            terminal
                .frame()
                .unwrap()
                .inline_images(0)
                .next()
                .unwrap()
                .1
                .raster()
                .unwrap()
                .rgba()
                .len(),
            6144
        );
        terminal.enable_window_updates();
        terminal.feed(b"\x1b]0;before\x07").unwrap();
        let osc = format!("\x1b]0;{}\x07OK", "x".repeat(4100));
        terminal.feed(osc.as_bytes()).unwrap();
        assert_eq!(terminal.window_title(), Some("before"));
    }
}
