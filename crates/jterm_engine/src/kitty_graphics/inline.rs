//! Bounded direct Kitty and SIXEL images at the active screen's cursor.

use super::{
    parse_hosted_command, Action, Assembled, Assembler, Caps, Command, Error, Format, Step,
};
use crate::terminal::{
    InlineImageId, InlineRaster, PlacedInlineImage, PreparedInlineImage, Terminal,
};
use std::sync::{Arc, Weak};

const RETAINED_BYTES: usize = 4 * 1024 * 1024;
const ENCODED_BYTES: usize = 4 * RETAINED_BYTES.div_ceil(3);
const MAX_RESOURCES: usize = 32;
const MAX_IMAGE_PLACEMENTS: usize = 32;
const MAX_PLACEMENTS: usize = 128;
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
    decode_png: Option<PngDecoder>,
    cell_pixels: (u16, u16),
}

struct RetainedImage {
    // SIXEL shares retention and placement limits, but Kitty deletion
    // commands must only select images created with Kitty APC packets.
    sixel: bool,
    client_id: Option<u32>,
    number: Option<u32>,
    generation: u64,
    alternate: bool,
    placement: Option<PlacedInlineImage>,
    named: Vec<NamedPlacement>,
    raster: Weak<InlineRaster>,
    uploaded: Option<Arc<InlineRaster>>,
    bytes: usize,
}

struct NamedPlacement {
    id: u32,
    placement: PlacedInlineImage,
}

impl RetainedImage {
    fn placement_ids(&self) -> Vec<InlineImageId> {
        self.placement
            .iter()
            .map(PlacedInlineImage::id)
            .chain(self.named.iter().map(|p| p.placement.id()))
            .collect()
    }
    fn placement_count(&self) -> usize {
        usize::from(self.placement.is_some()) + self.named.len()
    }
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
        let is_error = outcome.is_err();
        let status = match outcome {
            Ok(()) => "OK",
            Err(Error::Invalid(_)) => "EINVAL:invalid image transfer",
            Err(Error::TooLarge) => "ENOSPC:image resource limit",
            Err(Error::NotSupported(_)) => "ENOTSUP:unsupported image operation",
        };
        self.send_status(status, is_error)
    }

    fn missing_image(self) -> Option<String> {
        let id = self.id.filter(|&id| id != 0).unwrap_or(0);
        let number = self.number.filter(|&number| number != 0).unwrap_or(0);
        if id == 0 && number == 0 {
            return None;
        }
        let status = format!(
            "ENOENT:Put command refers to non-existent image with id: {id} and number: {number}"
        );
        self.send_status(&status, true)
    }

    fn send_status(self, status: &str, is_error: bool) -> Option<String> {
        if self.quiet == 2 || (self.quiet == 1 && !is_error) {
            return None;
        }
        let identity = match (
            self.id.filter(|&id| id != 0),
            self.number.filter(|&number| number != 0),
        ) {
            (Some(id), Some(number)) => format!("i={id},I={number}"),
            (Some(id), None) => format!("i={id}"),
            (None, Some(number)) => format!(",I={number}"),
            (None, None) => return None,
        };
        Some(format!("\x1b_G{identity};{status}\x1b\\"))
    }
}

enum EditOutcome {
    Applied,
    NumberPlaced(u32),
    MissingImage,
}

enum Source<'a> {
    Kitty(Assembled),
    Sixel(crate::sixel::Sixel<'a>, crate::colors::Rgb),
}

struct Transfer {
    reply: Reply,
    action: Action,
    placement: Option<Placement>,
}

#[derive(Clone, Copy)]
struct Placement {
    columns: Option<u32>,
    rows: Option<u32>,
    moves_cursor: bool,
    crop: (u32, u32, u32, u32),
    cell_offset: (u32, u32),
}

impl Placement {
    fn parse(command: &Command<'_>) -> Result<Self, Error> {
        if command.i32_value("z")?.unwrap_or_default() != 0 {
            return Err(Error::NotSupported("layer"));
        }
        let moves_cursor = match command.get("C") {
            None | Some("0") => true,
            Some("1") => false,
            _ => return Err(Error::Invalid("cursor policy")),
        };
        if command.placement.is_some_and(|id| id != 0) && moves_cursor {
            return Err(Error::NotSupported("moving named placement"));
        }
        let cell_offset = (
            command.u32_value("X")?.unwrap_or(0),
            command.u32_value("Y")?.unwrap_or(0),
        );
        Ok(Self {
            cell_offset,
            columns: command.u32_value("c")?.filter(|&size| size != 0),
            rows: command.u32_value("r")?.filter(|&size| size != 0),
            moves_cursor,
            crop: (
                command.u32_value("x")?.unwrap_or(0),
                command.u32_value("y")?.unwrap_or(0),
                command.u32_value("w")?.unwrap_or(0),
                command.u32_value("h")?.unwrap_or(0),
            ),
        })
    }

    fn source_rect(&self, pixels: (u32, u32)) -> Result<(u32, u32, u32, u32), Error> {
        let (x, y, w, h) = self.crop;
        let width = pixels.0.saturating_sub(x);
        let height = pixels.1.saturating_sub(y);
        let width = if w == 0 { width } else { w.min(width) };
        let height = if h == 0 { height } else { h.min(height) };
        if width == 0 || height == 0 {
            return Err(Error::NotSupported("empty source rectangle"));
        }
        Ok((x, y, width, height))
    }

    fn dimension(&self, pixels: (u32, u32), cell: (u16, u16)) -> Result<(u16, u16), Error> {
        let (width, height) = (u64::from(pixels.0), u64::from(pixels.1));
        let (cell_width, cell_height) = (u64::from(cell.0), u64::from(cell.1));
        let offset_x = u64::from(self.cell_offset.0).min(cell_width - 1);
        let offset_y = u64::from(self.cell_offset.1).min(cell_height - 1);
        let (cols, rows) = match self.columns.map(u64::from).zip(self.rows.map(u64::from)) {
            Some(size) => size,
            None => match (self.columns, self.rows) {
                (Some(cols), _) => {
                    let cols = u64::from(cols);
                    let rows =
                        ((cols * cell_width + offset_x) * height).div_ceil(width * cell_height);
                    // Native effective coverage and painted extent can diverge
                    // with a large perpendicular offset. Keep those layouts
                    // unsupported rather than silently losing a painted strip.
                    let paint_rows = (offset_y * width + (cols * cell_width - offset_x) * height)
                        .div_ceil(width * cell_height);
                    if paint_rows > rows {
                        return Err(Error::NotSupported("offset outside row coverage"));
                    }
                    (cols, rows)
                }
                (_, Some(rows)) => {
                    let rows = u64::from(rows);
                    let cols =
                        ((rows * cell_height + offset_y) * width).div_ceil(height * cell_width);
                    let paint_cols = (offset_x * height + (rows * cell_height - offset_y) * width)
                        .div_ceil(height * cell_width);
                    if paint_cols > cols {
                        return Err(Error::NotSupported("offset outside column coverage"));
                    }
                    (cols, rows)
                }
                _ => (
                    (width + offset_x).div_ceil(cell_width),
                    (height + offset_y).div_ceil(cell_height),
                ),
            },
        };
        Ok((
            cols.try_into().map_err(|_| Error::TooLarge)?,
            rows.try_into().map_err(|_| Error::TooLarge)?,
        ))
    }
}

impl InlineGraphics {
    pub(crate) fn new(cell_pixels: (u16, u16)) -> Self {
        Self {
            assembler: Assembler::new(CAPS),
            pending: None,
            retained: Vec::new(),
            decode_png: None,
            cell_pixels: (cell_pixels.0.max(1), cell_pixels.1.max(1)),
        }
    }

    pub(crate) fn enable_kitty(&mut self, decode_png: PngDecoder) {
        self.decode_png.get_or_insert(decode_png);
    }

    pub(crate) fn kitty_enabled(&self) -> bool {
        self.decode_png.is_some()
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
                image.placement = None;
                image.named.clear();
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
        if let Some(reply) = super::feature_query::reply(payload, &CAPS) {
            return reply;
        }
        let header = payload.strip_prefix(b"G")?.split(|&b| b == b';').next()?;
        let pid = if header.len() <= CAPS.max_control_bytes {
            std::str::from_utf8(header).ok().and_then(|header| {
                let fields: Vec<_> = header.split(',').filter(|s| !s.is_empty()).collect();
                if fields
                    .iter()
                    .all(|s| s.starts_with("m=") || s.starts_with("q="))
                {
                    self.assembler.pending_placement()
                } else {
                    fields
                        .iter()
                        .filter_map(|s| s.strip_prefix("p="))
                        .next_back()
                        .and_then(|s| super::parse_u32(s).ok())
                        .filter(|&id| id != 0)
                }
            })
        } else {
            None
        };
        let mut reply = self.apply_packet(terminal, cursor, payload)?;
        if let Some(pid) = pid {
            let separator = reply.find(';')?;
            reply.insert_str(separator, &format!(",p={pid}"));
        }
        Some(reply)
    }

    fn apply_packet(
        &mut self,
        terminal: &mut Terminal,
        cursor: (usize, usize),
        payload: &[u8],
    ) -> Option<String> {
        if let Some(reply) = super::feature_query::reply(payload, &CAPS) {
            return reply;
        }
        let mut command = match parse_hosted_command(payload, &CAPS) {
            Ok(command) => command,
            Err(error) => {
                self.cancel();
                return Reply::scan(payload).send(Err(error));
            }
        };
        command.id = command.id.filter(|&id| id != 0);
        command.number = command.number.filter(|&number| number != 0);
        let mut reply = Reply {
            id: command.id,
            number: command.number,
            quiet: command.quiet,
        };
        if command.id.is_some() && command.number.is_some() {
            return reply.send_status(
                "EINVAL:Must not specify both image id and image number",
                true,
            );
        }
        // A numbered data query without i= is not an image-data transfer.
        if command.action == Action::Query && command.id.is_none() && command.number.is_some() {
            return None;
        }
        if command.number.is_some() && matches!(command.action, Action::Transmit | Action::Display)
        {
            if let Err(error) = command.require_direct_transport() {
                self.cancel();
                return reply.send(Err(error));
            }
            let Some(id) = self.free_client_id(terminal.alternate_screen_active()) else {
                self.cancel();
                return reply.send(Err(Error::TooLarge));
            };
            command.id = Some(id);
            reply.id = Some(id);
        }
        // Kitty's client omits default m=0 on its final metadata-free APC.
        // Only an existing Hosted transfer gives that fragment an identity.
        let implicit_final = self.pending.is_some() && !command.metadata && !command.more_specified;
        let (chunk, transfer) = if command.is_continuation() || implicit_final {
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
                    return match self.edit_placement(terminal, cursor, &command) {
                        Ok(EditOutcome::Applied) if command.action == Action::Delete => None,
                        Ok(EditOutcome::Applied) => reply.send(Ok(())),
                        Ok(EditOutcome::NumberPlaced(id)) => Reply {
                            id: Some(id),
                            ..reply
                        }
                        .send(Ok(())),
                        Ok(EditOutcome::MissingImage) => reply.missing_image(),
                        Err(error) => reply.send(Err(error)),
                    };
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
            Ok(Step::Ready(assembled)) => transfer.reply.send(self.complete(
                terminal,
                cursor,
                transfer,
                Source::Kitty(assembled),
            )),
            Err(error) => transfer.reply.send(Err(error)),
            Ok(_) => unreachable!("the transfer either buffers or completes"),
        }
    }

    pub(crate) fn cell_pixels(&self, terminal: &Terminal) -> (u16, u16) {
        terminal.measured_cell_pixels().unwrap_or(self.cell_pixels)
    }

    pub(crate) fn display_sixel(
        &mut self,
        terminal: &mut Terminal,
        cursor: (usize, usize),
        payload: &[u8],
        background: crate::colors::Rgb,
    ) -> Result<(), Error> {
        let image = crate::sixel::Sixel::parse(payload).ok_or(Error::Invalid("SIXEL data"))?;
        // An anonymous placement has no client id or reply. It participates
        // in the same viewport checks and retained-frame budget as Kitty.
        let transfer = Transfer {
            reply: Reply::default(),
            action: Action::Display,
            placement: Some(Placement {
                columns: None,
                rows: None,
                moves_cursor: true,
                crop: (0, 0, 0, 0),
                cell_offset: (0, 0),
            }),
        };
        self.complete(terminal, cursor, transfer, Source::Sixel(image, background))
    }

    fn complete(
        &mut self,
        terminal: &mut Terminal,
        cursor: (usize, usize),
        transfer: Transfer,
        source: Source<'_>,
    ) -> Result<(), Error> {
        let sixel = matches!(source, Source::Sixel(..));
        let ((width, height), pid, png) = match &source {
            Source::Kitty(assembled) => (
                assembled.declared.ok_or(Error::Invalid("dimensions"))?,
                assembled.placement.filter(|&id| id != 0),
                assembled.format == Format::Png,
            ),
            Source::Sixel(image, _) => (image.dimensions(), None, false),
        };
        let bytes = width as usize * height as usize * 4;
        let client_id = transfer.reply.id.filter(|&id| id != 0);
        let alternate = terminal.alternate_screen_active();
        let replacing = client_id.map(|id| (id, alternate));
        let inherited = replacing
            .and_then(|(id, plane)| self.find(id, plane))
            .map(|index| (self.retained[index].number, self.retained[index].generation));
        let source_rect = transfer
            .placement
            .map(|p| p.source_rect((width, height)))
            .transpose()?;
        let mut reservation = transfer
            .placement
            .map(|placement| self.reserve(terminal, cursor, (width, height), &placement))
            .transpose()?;
        let previous_index = replacing.and_then(|(id, plane)| self.find(id, plane));
        if let Some(ticket) = reservation.take() {
            let removed = previous_index.map_or(0, |i| self.retained[i].placement_count());
            self.check_placement_limit(1, removed)?;
            let ignored =
                previous_index.map_or_else(Vec::new, |i| self.retained[i].placement_ids());
            let protected = self.named_ids();
            reservation = Some(if pid.is_some() || !protected.is_empty() {
                terminal
                    .protect_graphics_placement(ticket, pid.is_some(), &ignored, &protected)
                    .ok_or(Error::NotSupported("placement overlap or cluster anchor"))?
            } else {
                ticket
            });
        }
        // A fullscreen client can delete and immediately retransmit the same
        // PNG with new cell bounds. A published frame may still own the old
        // pixels. Only defer admission if there is a retired slot to compare.
        let retired = |image: &RetainedImage| {
            image.alternate == alternate
                && image.client_id.is_none()
                && image.placement_count() == 0
                && image.bytes == bytes
                && image.raster.strong_count() != 0
        };
        let compare = transfer.action == Action::Display
            && png
            && client_id.is_some()
            && self.retained.iter().any(retired);
        if transfer.action != Action::Query && !compare {
            self.admit(bytes, replacing)?;
        }
        let rgba = match source {
            Source::Sixel(image, background) => {
                image.into_rgba8(background).ok_or(Error::TooLarge)?
            }
            Source::Kitty(assembled) if png => {
                let decode = self.decode_png.ok_or(Error::NotSupported("PNG"))?;
                decode(&assembled.bytes, width, height).ok_or(Error::Invalid("PNG data"))?
            }
            Source::Kitty(assembled) => assembled.into_rgba8()?.0,
        };
        let raster = InlineRaster::new(width, height, rgba).ok_or(Error::Invalid("RGBA size"))?;
        if transfer.action == Action::Query {
            return Ok(());
        }
        let generation = if let Some((_, generation)) = inherited {
            generation
        } else {
            // Birth keys order the resources still in the store.
            self.retained
                .iter()
                .map(|image| image.generation)
                .max()
                .unwrap_or(0)
                .checked_add(1)
                .ok_or(Error::TooLarge)?
        };
        let number = transfer
            .reply
            .number
            .or(inherited.and_then(|(number, _)| number));
        let mut reuse = None;
        if compare {
            reuse = self.retained.iter().enumerate().find_map(|(index, image)| {
                if !retired(image) {
                    return None;
                }
                let old = image.raster.upgrade()?;
                (*old == raster).then_some((index, old))
            });
            if reuse.is_none() {
                self.admit(bytes, replacing)?;
            }
        }
        let (slot, raster) = match reuse {
            Some((index, old)) => (Some(index), old),
            None => (None, Arc::new(raster)),
        };
        let placement = reservation
            .map(|reservation| {
                Self::place(
                    terminal,
                    reservation,
                    Arc::clone(&raster),
                    source_rect,
                    transfer.placement.map_or((0, 0), |p| p.cell_offset),
                    transfer
                        .placement
                        .map_or((false, false), |p| (p.columns.is_some(), p.rows.is_some())),
                )
            })
            .transpose()?;
        // Clients can retransmit an ID after a repaint. Retire its old
        // placements only once the replacement has been decoded and placed.
        // Any published frame still holding the old raster keeps it charged.
        if let Some(index) = replacing.and_then(|(id, plane)| self.find(id, plane)) {
            let previous = &mut self.retained[index];
            if let Some(placement) = previous.placement.take() {
                terminal.remove_graphics_placement(&placement);
            }
            let named_ids: Vec<_> = previous
                .named
                .drain(..)
                .map(|named| named.placement.id())
                .collect();
            terminal.remove_visible_graphics_images(&named_ids);
            previous.client_id = None;
            previous.uploaded = None;
        }
        let (placement, named) = match (pid, placement) {
            (Some(id), Some(placement)) => (None, vec![NamedPlacement { id, placement }]),
            (_, placement) => (placement, Vec::new()),
        };
        let image = RetainedImage {
            sixel,
            client_id,
            number,
            generation,
            alternate,
            placement,
            named,
            raster: Arc::downgrade(&raster),
            uploaded: client_id.map(|_| raster),
            bytes,
        };
        if let Some(index) = slot {
            self.retained[index] = image;
        } else {
            self.retained.push(image);
        }
        Ok(())
    }

    fn reserve(
        &self,
        terminal: &Terminal,
        cursor: (usize, usize),
        pixels: (u32, u32),
        placement: &Placement,
    ) -> Result<PreparedInlineImage, Error> {
        let cell_pixels = self.cell_pixels(terminal);
        let (_, _, width, height) = placement.source_rect(pixels)?;
        let (columns, rows) = placement.dimension((width, height), cell_pixels)?;
        terminal
            .prepare_graphics_placement(cursor, columns, rows, placement.moves_cursor)
            .ok_or(Error::NotSupported("viewport placement"))
    }

    fn place(
        terminal: &mut Terminal,
        reservation: PreparedInlineImage,
        raster: Arc<InlineRaster>,
        source_rect: Option<(u32, u32, u32, u32)>,
        cell_offset: (u32, u32),
        explicit_dimensions: (bool, bool),
    ) -> Result<PlacedInlineImage, Error> {
        terminal
            .place_inline_raster(
                reservation,
                raster,
                source_rect,
                cell_offset,
                explicit_dimensions,
            )
            .ok_or(Error::NotSupported("viewport placement"))
    }

    fn find(&self, id: u32, alternate: bool) -> Option<usize> {
        self.retained
            .iter()
            .position(|image| image.client_id == Some(id) && image.alternate == alternate)
    }

    // Image numbers resolve by resource creation order, not most recent use.
    fn find_number(&self, number: u32, alternate: bool) -> Option<usize> {
        self.retained
            .iter()
            .enumerate()
            .filter(|(_, image)| {
                image.client_id.is_some()
                    && image.number == Some(number)
                    && image.alternate == alternate
            })
            .max_by_key(|(_, image)| image.generation)
            .map(|(index, _)| index)
    }

    fn free_client_id(&self, alternate: bool) -> Option<u32> {
        (1..=MAX_RESOURCES as u32 + 1).find(|&id| self.find(id, alternate).is_none())
    }

    pub(crate) fn named_ids(&self) -> Vec<InlineImageId> {
        self.retained
            .iter()
            .flat_map(|image| image.named.iter().map(|p| p.placement.id()))
            .collect()
    }
    fn check_placement_limit(&self, added: usize, removed: usize) -> Result<(), Error> {
        let count: usize = self
            .retained
            .iter()
            .map(RetainedImage::placement_count)
            .sum();
        if count.saturating_sub(removed) + added > MAX_PLACEMENTS {
            Err(Error::TooLarge)
        } else {
            Ok(())
        }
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
    ) -> Result<EditOutcome, Error> {
        command.require_direct_transport()?;
        if command.more || !command.payload_b64.is_empty() {
            return Err(Error::Invalid("placement data"));
        }
        if command.action == Action::Delete && matches!(command.get("d"), None | Some("a" | "A")) {
            let selected: Vec<_> = self
                .retained
                .iter()
                .enumerate()
                .filter_map(|(index, image)| {
                    if image.sixel || image.alternate != terminal.alternate_screen_active() {
                        return None;
                    }
                    let ids: Vec<_> = image
                        .placement_ids()
                        .into_iter()
                        .filter(|&id| terminal.graphics_placement_is_visible(id))
                        .collect();
                    (!ids.is_empty()).then_some((index, ids))
                })
                .collect();
            if selected.is_empty() {
                return Ok(EditOutcome::Applied);
            }
            let ids: Vec<_> = selected
                .iter()
                .flat_map(|(_, ids)| ids.iter().copied())
                .collect();
            terminal.remove_visible_graphics_images(&ids);
            for (index, ids) in selected {
                let image = &mut self.retained[index];
                if image
                    .placement
                    .as_ref()
                    .is_some_and(|p| ids.contains(&p.id()))
                {
                    image.placement = None;
                }
                image.named.retain(|p| !ids.contains(&p.placement.id()));
                if command.get("d") == Some("A")
                    && image.placement_count() == 0
                    && !image
                        .raster
                        .upgrade()
                        .is_some_and(|r| terminal.graphics_raster_has_history_reference(&r))
                {
                    image.client_id = None;
                    image.uploaded = None;
                }
            }
            return Ok(EditOutcome::Applied);
        }
        let alternate = terminal.alternate_screen_active();
        let by_number = command.number.is_some();
        let index = if let Some(number) = command.number {
            if command.action == Action::Delete && matches!(command.get("d"), Some("i" | "I")) {
                return Ok(EditOutcome::Applied);
            }
            self.find_number(number, alternate)
        } else {
            let id = command
                .id
                .ok_or(Error::NotSupported("placement without an image ID"))?;
            self.find(id, alternate)
        };
        match command.action {
            Action::Delete => {
                let delete_pixels = match command.get("d") {
                    Some("i") => false,
                    Some("I") => true,
                    Some("n") if by_number => false,
                    Some("N") if by_number => true,
                    _ => return Err(Error::NotSupported("delete selector")),
                };
                if let Some(index) = index {
                    let image = &mut self.retained[index];
                    let pid = command.placement.filter(|&id| id != 0);
                    let mut matched = false;
                    if pid.is_none() {
                        if let Some(p) = image.placement.take() {
                            terminal.remove_graphics_placement(&p);
                            matched = true;
                        }
                    }
                    let mut kept = Vec::new();
                    let mut removed = Vec::new();
                    for p in image.named.drain(..) {
                        if pid.is_none() || pid == Some(p.id) {
                            removed.push(p.placement.id());
                            matched = true;
                        } else {
                            kept.push(p);
                        }
                    }
                    image.named = kept;
                    terminal.remove_visible_graphics_images(&removed);
                    let release = if matches!(command.get("d"), Some("N")) {
                        true
                    } else {
                        matched || pid.is_none()
                    };
                    if delete_pixels && release && image.placement_count() == 0 {
                        image.client_id = None;
                        image.uploaded = None;
                    }
                }
            }
            Action::Placement => {
                let Some(index) = index else {
                    return Ok(EditOutcome::MissingImage);
                };
                let placement = Placement::parse(command)?;
                let Some(raster) = self.retained[index].raster.upgrade() else {
                    return Ok(EditOutcome::MissingImage);
                };
                let mut reservation = self.reserve(
                    terminal,
                    cursor,
                    (raster.width(), raster.height()),
                    &placement,
                )?;
                let source_rect = Some(placement.source_rect((raster.width(), raster.height()))?);
                let pid = command.placement.filter(|&id| id != 0);
                let existing =
                    pid.and_then(|id| self.retained[index].named.iter().position(|p| p.id == id));
                let replacing = if pid.is_some() {
                    existing.is_some()
                } else {
                    self.retained[index].placement.is_some()
                };
                if !replacing && self.retained[index].placement_count() >= MAX_IMAGE_PLACEMENTS {
                    return Err(Error::TooLarge);
                }
                self.check_placement_limit(usize::from(!replacing), 0)?;
                let ignored: Vec<_> = if let Some(i) = existing {
                    vec![self.retained[index].named[i].placement.id()]
                } else if pid.is_none() {
                    self.retained[index]
                        .placement
                        .iter()
                        .map(PlacedInlineImage::id)
                        .collect()
                } else {
                    Vec::new()
                };
                let protected = self.named_ids();
                if pid.is_some() || !protected.is_empty() {
                    reservation = terminal
                        .protect_graphics_placement(
                            reservation,
                            pid.is_some(),
                            &ignored,
                            &protected,
                        )
                        .ok_or(Error::NotSupported("placement overlap or cluster anchor"))?;
                }
                let image = &mut self.retained[index];
                if let Some(i) = existing {
                    let old = image.named.remove(i);
                    terminal.remove_visible_graphics_images(&[old.placement.id()]);
                } else if pid.is_none() {
                    if let Some(old) = image.placement.take() {
                        terminal.remove_graphics_placement(&old);
                    }
                }
                let next = Self::place(
                    terminal,
                    reservation,
                    raster,
                    source_rect,
                    placement.cell_offset,
                    (placement.columns.is_some(), placement.rows.is_some()),
                )?;
                if let Some(id) = pid {
                    image.named.push(NamedPlacement {
                        id,
                        placement: next,
                    });
                } else {
                    image.placement = Some(next);
                }
                if by_number {
                    return Ok(EditOutcome::NumberPlaced(
                        image.client_id.expect("numbered resource has an ID"),
                    ));
                }
            }
            _ => unreachable!("only placement and deletion edit an existing image"),
        }
        Ok(EditOutcome::Applied)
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
    fn expired_positive_put_is_missing_without_mutating_the_frame() {
        let mut terminal = terminal();
        let mut graphics = InlineGraphics::new((8, 16));
        graphics.retained.push(RetainedImage {
            sixel: false,
            number: None,
            generation: 0,
            named: Vec::new(),
            client_id: Some(404),
            alternate: false,
            placement: None,
            raster: Weak::new(),
            uploaded: None,
            bytes: 4,
        });
        let command = parse_hosted_command(b"Ga=p,i=404", &CAPS).unwrap();
        let before = terminal.frame().unwrap();
        assert!(matches!(
            graphics.edit_placement(&mut terminal, (0, 0), &command),
            Ok(EditOutcome::MissingImage)
        ));
        assert_eq!(terminal.frame().unwrap(), before);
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
    fn sidebar_resize_reuses_identical_pixels_held_by_a_published_frame() {
        let mut terminal = Terminal::new(5, 80).unwrap();
        // A 768² PNG header plus one byte to distinguish the mock decoder's pixels.
        terminal.enable_inline_graphics((16, 32), |data, w, h| {
            Some(vec![*data.get(24)?; (w * h * 4) as usize])
        });
        terminal.feed(b"\x1b[?1049h").unwrap();
        let upload =
            |cols, data| format!("\x1b_Ga=T,t=d,f=100,c={cols},r=3,C=1,i=49408;{data}\x1b\\");
        let png = "iVBORw0KGgoAAAANSUhEUgAAAwAAAAMAAA==";
        let changed = "iVBORw0KGgoAAAANSUhEUgAAAwAAAAMAAQ==";
        let delete = b"\x1b_Ga=d,d=I,i=49408,q=2\x1b\\";
        let ok = b"\x1b_Gi=49408;OK\x1b\\";
        assert_eq!(terminal.feed(upload(30, png).as_bytes()).unwrap(), ok);
        let held = terminal.frame().unwrap();
        let (_, old, _) = held.inline_images(0).next().unwrap();
        terminal.feed(delete).unwrap();
        assert!(terminal.frame().unwrap().inline_images(0).next().is_none());
        assert_eq!(terminal.feed(upload(40, png).as_bytes()).unwrap(), ok);
        let resized = terminal.frame().unwrap();
        let (_, new, _) = resized.inline_images(0).next().unwrap();
        assert_ne!(new.id(), old.id());
        assert_eq!((old.columns(), new.columns()), (30, 40));
        assert!(std::ptr::eq(old.raster().unwrap(), new.raster().unwrap()));

        terminal.feed(delete).unwrap();
        assert!(terminal
            .feed(b"\x1b_Ga=p,i=49408\x1b\\")
            .unwrap()
            .starts_with(b"\x1b_Gi=49408;ENOENT:"));
        let different = upload(20, changed);
        assert!(terminal
            .feed(different.as_bytes())
            .unwrap()
            .starts_with(b"\x1b_Gi=49408;ENOSPC:"));
        assert!(terminal.frame().unwrap().inline_images(0).next().is_none());
        drop(resized);
        drop(held);
        assert_eq!(terminal.feed(different.as_bytes()).unwrap(), ok);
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
