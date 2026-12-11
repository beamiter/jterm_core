//! XTerm's ten saved palette slots and their independently reported positions.
use crate::colors::{ColorState, Rgb};

#[derive(Default)]
pub(crate) struct PaletteStack {
    slots: [Option<Box<Palette>>; 10],
    used: usize,
    last: usize,
}

struct Palette {
    foreground: Rgb,
    background: Rgb,
    cursor: Rgb,
    indexed: [Rgb; 256],
}

impl PaletteStack {
    pub(crate) fn push(&mut self, colors: &ColorState, parameter: Option<u16>) {
        let index = match parameter {
            None | Some(0) => self.used,
            Some(index) => usize::from(index) - 1,
        };
        let Some(slot) = self.slots.get_mut(index) else {
            return;
        };
        *slot = Some(Box::new(Palette {
            foreground: colors.effective_foreground(),
            background: colors.effective_background(),
            cursor: colors.effective_cursor(),
            indexed: std::array::from_fn(|index| colors.palette_color(index as u8)),
        }));
        // XTerm distinguishes an omitted parameter from explicit zero. An
        // indexed store selects that position without changing the high-water
        // mark, which only bare pushes advance.
        match parameter {
            None => {
                self.used += 1;
                self.last = self.last.max(self.used);
            }
            Some(position) => self.used = usize::from(position),
        }
    }

    pub(crate) fn pop(
        &mut self,
        current: &ColorState,
        parameter: Option<u16>,
    ) -> Option<ColorState> {
        let index = match parameter {
            None | Some(0) => self.used.checked_sub(1)?,
            Some(index) => usize::from(index) - 1,
        };
        let palette = self.slots.get(index)?.as_ref()?;
        self.used = index;
        let mut restored = current.clone();
        let defaults = ColorState::new(current.defaults());
        restore_color(
            &mut restored.dynamic_fg,
            defaults.effective_foreground(),
            palette.foreground,
        );
        restore_color(
            &mut restored.dynamic_bg,
            defaults.effective_background(),
            palette.background,
        );
        restore_color(
            &mut restored.dynamic_cursor_color,
            defaults.effective_cursor(),
            palette.cursor,
        );
        for (index, &color) in palette.indexed.iter().enumerate() {
            restore_color(
                &mut restored.dynamic_palette[index],
                defaults.palette_color(index as u8),
                color,
            );
        }
        Some(restored)
    }

    pub(crate) fn report(&self) -> Vec<u8> {
        format!("\x1b[?{};{}#Q", self.used, self.last).into_bytes()
    }
}

fn restore_color(slot: &mut Option<Rgb>, default: Rgb, color: Rgb) {
    if slot.unwrap_or(default) != color {
        *slot = (color != default).then_some(color);
    }
}
