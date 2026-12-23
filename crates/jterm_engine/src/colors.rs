//! Profiled dynamic color ownership, independent of UI and PTY.
//! Replies are returned in operation order for immediate host delivery.
use crate::{
    semantics::{Effect, Effects},
    Color, TerminalCell,
};
use std::sync::LazyLock;

mod named;

pub type Rgb = (u8, u8, u8);
pub type DynamicColorPalette = [Option<Rgb>; 256];

/// Paint for a physical cell in an immutable frame or history page.
/// The underline ink defaults to the displayed foreground. Its style,
/// font weight, dimming and blink timing remain separate style decisions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolvedCellColors {
    pub foreground: Rgb,
    pub background: Rgb,
    pub underline: Rgb,
}

pub(crate) fn paint_color_state(colors: Option<&ColorState>, reverse_video: bool) -> &ColorState {
    // A captured theme already reflects DECSCNM. Only fallback palettes
    // need reversal, and neither palette is built on the per-cell path.
    static DEFAULT: LazyLock<ColorState> = LazyLock::new(ColorState::default);
    static REVERSED: LazyLock<ColorState> =
        LazyLock::new(|| ColorState::new(TerminalDefaultColors::default().reversed_screen()));
    match colors {
        Some(colors) => colors,
        None if reverse_video => &REVERSED,
        None => &DEFAULT,
    }
}

pub(crate) fn resolve_cell_colors(
    colors: Option<&ColorState>,
    reverse_video: bool,
    cells: &[TerminalCell],
    col: usize,
    underline: Option<Color>,
) -> Option<ResolvedCellColors> {
    let cell = cells.get(col)?;
    let colors = paint_color_state(colors, reverse_video);
    let mut flags = cell.flags;
    if col > 0 && flags.wide_continuation() && !flags.wide() {
        let lead = cells[col - 1].flags;
        if lead.wide() && !lead.wide_continuation() {
            flags = flags.resolve_wide_tail_paint(lead);
        }
    }
    let mut foreground = colors.resolve_color(cell.foreground, colors.effective_foreground());
    let mut background = colors.resolve_color(cell.background, colors.effective_background());
    if flags.inverse() {
        std::mem::swap(&mut foreground, &mut background);
    }
    let underline = if flags.concealed() {
        foreground = background;
        background
    } else {
        colors.resolve_color(underline.unwrap_or(Color::Default), foreground)
    };
    Some(ResolvedCellColors {
        foreground,
        background,
        underline,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalDefaultColors {
    pub foreground: Rgb,
    pub background: Rgb,
    pub cursor: Rgb,
    pub ansi: [Rgb; 16],
}
impl TerminalDefaultColors {
    /// Screen reversal swaps default ink/paper and the black/white palette pairs.
    pub const fn reversed_screen(mut self) -> Self {
        std::mem::swap(&mut self.foreground, &mut self.background);
        self.ansi.swap(0, 7);
        self.ansi.swap(8, 15);
        self
    }
}
impl Default for TerminalDefaultColors {
    fn default() -> Self {
        let mut ansi = [(0, 0, 0); 16];
        for (idx, slot) in ansi.iter_mut().enumerate() {
            *slot = ColorState::default_256_color(idx as u8);
        }
        Self {
            foreground: (255, 255, 255),
            background: (0, 0, 0),
            cursor: (255, 255, 255),
            ansi,
        }
    }
}
/// Override storage shared across frontends; defaults and protocol policy stay profiled.
#[derive(Clone, PartialEq, Eq)]
pub struct ProfiledColorState<D> {
    pub default_colors: D,
    pub dynamic_fg: Option<Rgb>,
    pub dynamic_bg: Option<Rgb>,
    pub dynamic_cursor_color: Option<Rgb>,
    pub dynamic_palette: DynamicColorPalette,
}
/// Ember colors retain their original API and debug representation.
pub type ColorState = ProfiledColorState<TerminalDefaultColors>;
/// Frost override storage. The host supplies defaults for each operation.
///
/// Ember parsing is intentionally unavailable on this profile.
/// ```compile_fail
/// use jterm_engine::colors::DynamicColorState;
/// DynamicColorState::parse_color_spec("rgb:8/8/8");
/// ```
/// ```compile_fail
/// use jterm_engine::colors::DynamicColorState;
/// DynamicColorState::default().apply_ember_osc("10", "?", b"\x07");
/// ```
/// The owner is deliberately not Copy; saved-primary snapshots use explicit clone.
/// ```compile_fail
/// use jterm_engine::colors::DynamicColorState;
/// fn requires_copy<T: Copy>() {}
/// requires_copy::<DynamicColorState>();
/// ```
/// ```compile_fail
/// use jterm_engine::colors::DynamicColorState;
/// DynamicColorState::default().effective_foreground();
/// ```
/// ```compile_fail
/// use jterm_engine::colors::{DynamicColorState, TerminalDefaultColors};
/// DynamicColorState::default().set_theme(TerminalDefaultColors::default(), true);
/// ```
/// Ember also remains non-Copy.
/// ```compile_fail
/// use jterm_engine::colors::ColorState;
/// fn requires_copy<T: Copy>() {}
/// requires_copy::<ColorState>();
/// ```
pub type DynamicColorState = ProfiledColorState<()>;
impl<D: core::fmt::Debug> core::fmt::Debug for ProfiledColorState<D> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ColorState")
            .field("default_colors", &self.default_colors)
            .field("dynamic_fg", &self.dynamic_fg)
            .field("dynamic_bg", &self.dynamic_bg)
            .field("dynamic_cursor_color", &self.dynamic_cursor_color)
            .field("dynamic_palette", &self.dynamic_palette)
            .finish()
    }
}
impl<D: Default> Default for ProfiledColorState<D> {
    fn default() -> Self {
        Self::new(D::default())
    }
}
impl<D> ProfiledColorState<D> {
    pub const fn new(default_colors: D) -> Self {
        Self {
            default_colors,
            dynamic_fg: None,
            dynamic_bg: None,
            dynamic_cursor_color: None,
            dynamic_palette: [None; 256],
        }
    }
    pub fn foreground_override(&self) -> Option<Rgb> {
        self.dynamic_fg
    }
    pub fn background_override(&self) -> Option<Rgb> {
        self.dynamic_bg
    }
    pub fn cursor_override(&self) -> Option<Rgb> {
        self.dynamic_cursor_color
    }
    pub fn palette_overrides(&self) -> &DynamicColorPalette {
        &self.dynamic_palette
    }
    /// Clear overrides only; the host decides when this is appropriate.
    pub fn reset_dynamic(&mut self) {
        self.dynamic_fg = None;
        self.dynamic_bg = None;
        self.dynamic_cursor_color = None;
        self.dynamic_palette = [None; 256];
    }
}
#[derive(Clone, Copy)]
enum OscColorProfile {
    Ember,
    Frost,
    Hosted,
}

impl OscColorProfile {
    fn parse(self, spec: &str) -> Option<Rgb> {
        if matches!(self, Self::Hosted) {
            return parse_rgb_device_color(spec).or_else(|| named::parse(spec));
        }
        if let Some(hex) = spec.strip_prefix('#') {
            if hex.len() != 6 || !hex.is_ascii() {
                return None;
            }
            return Some((
                u8::from_str_radix(&hex[0..2], 16).ok()?,
                u8::from_str_radix(&hex[2..4], 16).ok()?,
                u8::from_str_radix(&hex[4..6], 16).ok()?,
            ));
        }

        let mut components = spec.strip_prefix("rgb:")?.split('/');
        let (r, g, b) = (components.next()?, components.next()?, components.next()?);
        if components.next().is_some() {
            return None;
        }
        let digits = r.len();
        if matches!(self, Self::Ember)
            && (!(1..=4).contains(&digits) || g.len() != digits || b.len() != digits)
        {
            return None;
        }
        let r = u16::from_str_radix(r, 16).ok()?;
        let g = u16::from_str_radix(g, 16).ok()?;
        let b = u16::from_str_radix(b, 16).ok()?;
        match self {
            Self::Ember => {
                let max = (1u32 << (digits * 4)) - 1;
                let scaled = |component| ((u32::from(component) * 255 + max / 2) / max) as u8;
                Some((scaled(r), scaled(g), scaled(b)))
            }
            Self::Frost => {
                // The original parser keys every channel's scale to the first
                // channel's raw length and accepts mixed component widths.
                let scale = if digits == 4 { 257 } else { 1 };
                Some(((r / scale) as u8, (g / scale) as u8, (b / scale) as u8))
            }
            Self::Hosted => unreachable!("Hosted uses the RGB Device grammar"),
        }
    }
}

fn parse_rgb_device_color(spec: &str) -> Option<Rgb> {
    fn component(hex: &str, scale: bool) -> Option<u8> {
        if !(1..=4).contains(&hex.len()) || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        let bits = hex.len() * 4;
        let value = u32::from_str_radix(hex, 16).ok()?;
        let channel = if scale {
            value * u32::from(u16::MAX) / ((1u32 << bits) - 1)
        } else {
            value << (16 - bits)
        };
        // Match XTerm on an RGB888 display and the engine's stored precision.
        Some((channel >> 8) as u8)
    }

    if let Some(hex) = spec.strip_prefix('#') {
        if !matches!(hex.len(), 3 | 6 | 9 | 12) || !hex.is_ascii() {
            return None;
        }
        let width = hex.len() / 3;
        return Some((
            component(&hex[..width], false)?,
            component(&hex[width..2 * width], false)?,
            component(&hex[2 * width..], false)?,
        ));
    }
    let (space, value) = spec.split_once(':')?;
    if !space.eq_ignore_ascii_case("rgb") {
        return None;
    }
    let mut components = value.split('/');
    let (red, green, blue) = (components.next()?, components.next()?, components.next()?);
    if components.next().is_some() {
        return None;
    }
    Some((
        component(red, true)?,
        component(green, true)?,
        component(blue, true)?,
    ))
}

fn color_reply(
    command: std::fmt::Arguments<'_>,
    (r, g, b): Rgb,
    terminator: &[u8],
    effects: &mut Effects,
) {
    let (r, g, b) = (u16::from(r) * 257, u16::from(g) * 257, u16::from(b) * 257);
    let mut reply = format!("\x1b]{command};rgb:{r:04x}/{g:04x}/{b:04x}").into_bytes();
    reply.extend_from_slice(terminator);
    effects.push(Effect::Reply(reply));
}

impl<D> ProfiledColorState<D> {
    fn apply_color_osc(
        &mut self,
        command: &str,
        value: &str,
        terminator: &[u8],
        defaults: TerminalDefaultColors,
        profile: OscColorProfile,
    ) -> Effects {
        let mut effects = Effects::new();
        match command {
            "4" => self.osc_palette(value, terminator, defaults, profile, &mut effects),
            "104" => self.reset_osc_palette(value),
            "10" | "11" | "12" => {
                self.osc_color(command, value, terminator, defaults, profile, &mut effects);
            }
            "110" | "111" | "112" => self.reset_osc_color(command),
            _ => {}
        }
        effects
    }

    fn osc_color(
        &mut self,
        command: &str,
        value: &str,
        terminator: &[u8],
        defaults: TerminalDefaultColors,
        profile: OscColorProfile,
        effects: &mut Effects,
    ) {
        let start = match command {
            "10" => 10,
            "11" => 11,
            "12" => 12,
            _ => return,
        };
        for (command, value) in (start..=12).zip(value.split(';')) {
            let (slot, fallback) = match command {
                10 => (&mut self.dynamic_fg, defaults.foreground),
                11 => (&mut self.dynamic_bg, defaults.background),
                _ => (&mut self.dynamic_cursor_color, defaults.cursor),
            };
            if value == "?" {
                color_reply(
                    format_args!("{command}"),
                    slot.unwrap_or(fallback),
                    terminator,
                    effects,
                );
            } else if let Some(rgb) = profile.parse(value) {
                *slot = Some(rgb);
            }
        }
    }

    pub fn reset_osc_color(&mut self, command: &str) {
        match command {
            "110" => self.dynamic_fg = None,
            "111" => self.dynamic_bg = None,
            "112" => self.dynamic_cursor_color = None,
            _ => {}
        }
    }

    fn osc_palette(
        &mut self,
        value: &str,
        terminator: &[u8],
        defaults: TerminalDefaultColors,
        profile: OscColorProfile,
        effects: &mut Effects,
    ) {
        let mut parts = value.split(';');
        while let (Some(index), Some(spec)) = (parts.next(), parts.next()) {
            let Ok(index) = index.parse::<u8>() else {
                continue;
            };
            if spec == "?" {
                let color = self.palette_color_with_defaults(index, defaults);
                color_reply(format_args!("4;{index}"), color, terminator, effects);
            } else if let Some(rgb) = profile.parse(spec) {
                self.dynamic_palette[usize::from(index)] = Some(rgb);
            }
        }
    }

    pub fn reset_osc_palette(&mut self, value: &str) {
        if value.is_empty() {
            self.dynamic_palette = [None; 256];
            return;
        }
        for index in value.split(';').filter(|s| !s.is_empty()) {
            if let Ok(index) = index.parse::<u8>() {
                self.dynamic_palette[usize::from(index)] = None;
            }
        }
    }

    fn palette_color_with_defaults(&self, index: u8, defaults: TerminalDefaultColors) -> Rgb {
        self.dynamic_palette[usize::from(index)].unwrap_or_else(|| {
            defaults
                .ansi
                .get(usize::from(index))
                .copied()
                .unwrap_or_else(|| ColorState::default_256_color(index))
        })
    }
}

impl ColorState {
    pub(crate) fn reverse_screen(&mut self) {
        let foreground = self.effective_foreground();
        let background = self.effective_background();
        if foreground != background && self.effective_cursor() == foreground {
            self.dynamic_cursor_color = Some(background);
        }
        self.default_colors = self.default_colors.reversed_screen();
        std::mem::swap(&mut self.dynamic_fg, &mut self.dynamic_bg);
        self.dynamic_palette.swap(0, 7);
        self.dynamic_palette.swap(8, 15);
    }

    pub fn defaults(&self) -> TerminalDefaultColors {
        self.default_colors
    }
    pub fn effective_foreground(&self) -> Rgb {
        self.dynamic_fg.unwrap_or(self.default_colors.foreground)
    }
    pub fn effective_background(&self) -> Rgb {
        self.effective_default_background()
    }
    pub fn effective_cursor(&self) -> Rgb {
        self.dynamic_cursor_color
            .unwrap_or(self.default_colors.cursor)
    }
    pub fn palette_color(&self, idx: u8) -> Rgb {
        self.palette_color_with_defaults(idx, self.default_colors)
    }
    /// Resolve a raw color against this palette and a plane-specific default.
    /// This preserves every direct RGB byte independently of palette changes.
    #[inline]
    pub fn resolve_color(&self, color: Color, default: Rgb) -> Rgb {
        match color {
            Color::Default => default,
            Color::Rgb(r, g, b) => (r, g, b),
            _ => self.palette_color(color.palette_index().expect("palette color")),
        }
    }
    /// Only a host theme update emits a subscribed color-scheme change.
    pub fn set_theme(&mut self, colors: TerminalDefaultColors, subscribed_2031: bool) -> Effects {
        let mut effects = Effects::new();
        if let Some(report) = self.set_theme_and_report(colors, subscribed_2031) {
            effects.push(Effect::Reply(report.to_vec()));
        }
        effects
    }

    pub(crate) fn set_theme_and_report(
        &mut self,
        colors: TerminalDefaultColors,
        subscribed: bool,
    ) -> Option<&'static [u8]> {
        let before = subscribed.then(|| self.color_scheme_report());
        self.default_colors = colors;
        before
            .filter(|before| *before != self.color_scheme_report())
            .map(|_| self.color_scheme_wire_report())
    }
    /// Answer query-only packets without making a mutable palette snapshot.
    /// Mixed queries and writes keep their ordered mutation path.
    pub(crate) fn query_ember_osc(
        &self,
        command: &str,
        value: &str,
        terminator: &[u8],
    ) -> Option<Effects> {
        let mut effects = Effects::new();
        match command {
            "10" | "11" | "12" => {
                let start = match command {
                    "10" => 10,
                    "11" => 11,
                    _ => 12,
                };
                if !value.split(';').take(13 - start).all(|spec| spec == "?") {
                    return None;
                }
                for (command, _) in (start..=12).zip(value.split(';')) {
                    let color = match command {
                        10 => self.effective_foreground(),
                        11 => self.effective_background(),
                        _ => self.effective_cursor(),
                    };
                    color_reply(format_args!("{command}"), color, terminator, &mut effects);
                }
            }
            "4" => {
                let mut parts = value.split(';');
                while let (Some(_), Some(spec)) = (parts.next(), parts.next()) {
                    if spec != "?" {
                        return None;
                    }
                }
                let mut parts = value.split(';');
                while let (Some(index), Some(_)) = (parts.next(), parts.next()) {
                    if let Ok(index) = index.parse::<u8>() {
                        color_reply(
                            format_args!("4;{index}"),
                            self.palette_color(index),
                            terminator,
                            &mut effects,
                        );
                    }
                }
            }
            _ => return None,
        }
        Some(effects)
    }

    /// The terminator is supplied by the current OSC.
    pub fn apply_ember_osc(&mut self, command: &str, value: &str, terminator: &[u8]) -> Effects {
        self.apply_color_osc(
            command,
            value,
            terminator,
            self.default_colors,
            OscColorProfile::Ember,
        )
    }

    pub(crate) fn apply_hosted_osc(
        &mut self,
        command: &str,
        value: &str,
        terminator: &[u8],
    ) -> Effects {
        self.apply_color_osc(
            command,
            value,
            terminator,
            self.default_colors,
            OscColorProfile::Hosted,
        )
    }
    pub fn effective_default_background(&self) -> (u8, u8, u8) {
        self.dynamic_bg.unwrap_or(self.default_colors.background)
    }
    pub fn color_scheme_report(&self) -> u8 {
        let (r, g, b) = self.effective_default_background();
        let luma = 0.2126 * r as f32 + 0.7152 * g as f32 + 0.0722 * b as f32;
        if luma < 128.0 {
            1
        } else {
            2
        }
    }

    pub(crate) fn color_scheme_wire_report(&self) -> &'static [u8] {
        if self.color_scheme_report() == 1 {
            b"\x1b[?997;1n"
        } else {
            b"\x1b[?997;2n"
        }
    }
    pub fn handle_osc_color(
        &mut self,
        command: &str,
        value: &str,
        terminator: &[u8],
        effects: &mut Effects,
    ) {
        self.osc_color(
            command,
            value,
            terminator,
            self.default_colors,
            OscColorProfile::Ember,
            effects,
        );
    }
    pub fn handle_osc_palette(&mut self, value: &str, terminator: &[u8], effects: &mut Effects) {
        self.osc_palette(
            value,
            terminator,
            self.default_colors,
            OscColorProfile::Ember,
            effects,
        );
    }
    pub fn default_256_color(idx: u8) -> (u8, u8, u8) {
        const ANSI: [(u8, u8, u8); 16] = [
            (0, 0, 0),
            (205, 0, 0),
            (0, 205, 0),
            (205, 205, 0),
            (0, 0, 238),
            (205, 0, 205),
            (0, 205, 205),
            (229, 229, 229),
            (127, 127, 127),
            (255, 0, 0),
            (0, 255, 0),
            (255, 255, 0),
            (92, 92, 255),
            (255, 0, 255),
            (0, 255, 255),
            (255, 255, 255),
        ];
        match idx {
            0..=15 => ANSI[idx as usize],
            16..=231 => {
                let idx = idx - 16;
                let r_idx = idx / 36;
                let g_idx = (idx % 36) / 6;
                let b_idx = idx % 6;
                let scale = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
                (scale(r_idx), scale(g_idx), scale(b_idx))
            }
            232..=255 => {
                let gray = 8 + (idx - 232) * 10;
                (gray, gray, gray)
            }
        }
    }
    pub fn parse_color_spec(spec: &str) -> Option<Rgb> {
        OscColorProfile::Ember.parse(spec)
    }
}

impl DynamicColorState {
    /// Apply the Frost legacy OSC color rules with host-supplied theme fallbacks.
    pub fn apply_frost_osc(
        &mut self,
        command: &str,
        value: &str,
        terminator: &[u8],
        defaults: TerminalDefaultColors,
    ) -> Effects {
        self.apply_color_osc(command, value, terminator, defaults, OscColorProfile::Frost)
    }

    pub fn parse_frost_color_spec(spec: &str) -> Option<Rgb> {
        OscColorProfile::Frost.parse(spec)
    }
}

#[cfg(test)]
mod immutable_query_tests {
    use super::*;

    #[test]
    fn immutable_queries_match_the_ordered_color_owner() {
        let mut colors = ColorState::default();
        colors.apply_ember_osc("4", "3;#123456", b"\x07");
        colors.apply_ember_osc("10", "#102030;#405060;#708090", b"\x07");
        for terminator in [b"\x07".as_slice(), b"\x1b\\"] {
            for (command, value) in [
                ("10", "?"),
                ("10", "?;?;?"),
                ("11", "?;?"),
                ("12", "?;ignored"),
                ("4", "3;?;255;?"),
                ("4", "invalid;?;3;?;5"),
                ("4", ""),
            ] {
                let mut reference = colors.clone();
                let expected = reference.apply_ember_osc(command, value, terminator);
                assert_eq!(
                    colors.query_ember_osc(command, value, terminator),
                    Some(expected)
                );
                assert_eq!(reference, colors);
            }
        }
        for (command, value) in [
            ("10", "?;#ff00ff"),
            ("11", "#000000"),
            ("4", "3;?;4;#000000"),
            ("104", ""),
        ] {
            assert_eq!(colors.query_ember_osc(command, value, b"\x07"), None);
        }
    }
}
