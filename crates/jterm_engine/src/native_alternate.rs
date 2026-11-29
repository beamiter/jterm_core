//! Ordered native alternate-screen transitions. The engine switches the actual
//! grid, drawing state and keyboard stacks. Hosts retain selection, graphics,
//! history and rendering work at the explicit synchronous hook boundaries.
use crate::colors::DynamicColorState;
use crate::grid::Color;
use crate::hyperlink::HyperlinkId;
use crate::mode_mutation::NativeModeProfile;
use crate::protocol_state::ProtocolState;
use crate::screen::{AlternateRestorePolicy, ScreenState};
use std::ops::Range;

pub struct NativeAlternateState<'a> {
    pub screen: &'a mut ScreenState,
    pub protocol: &'a mut ProtocolState,
    pub global_background: &'a mut Color,
}

pub struct FrostAlternateState<'a> {
    pub native: NativeAlternateState<'a>,
    pub disabled: bool,
    pub saved_background: &'a mut Color,
    pub colors: &'a mut DynamicColorState,
    pub saved_colors: &'a mut DynamicColorState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NativeAlternateHook {
    PrepareEntry,
    PrepareExit,
    GridSwapped,
    OwnershipChanged {
        entering: bool,
    },
    /// The active alternate grid was cleared. This also covers a repeated
    /// 1049 set and a 1047 reset, before swapping back to primary.
    EntryCleared {
        rows: Range<usize>,
    },
    ClearSelection,
    /// Frost's original clear includes ordered history admission and paint
    /// invalidation. Its mode bit must remain unchanged until this returns.
    ClearAlternate,
    FinalizeAlternate,
    Repaint {
        rows: Range<usize>,
    },
}

pub trait NativeAlternateHost {
    fn alternate_state(&mut self) -> NativeAlternateState<'_>;
    fn alternate_hook(&mut self, hook: NativeAlternateHook);
}

pub trait FrostAlternateHost: NativeAlternateHost {
    fn frost_alternate_state(&mut self) -> FrostAlternateState<'_>;
}

/// Ember retains its native DEC 47/1047/1049 save/clear policy. A repeated entry
/// has no effects, including no keyboard-stack swap or host notification.
pub fn enter_ember(host: &mut impl NativeAlternateHost, save_cursor: bool, clear: bool) -> bool {
    if host.alternate_state().screen.use_alt_buffer {
        return false;
    }
    host.alternate_hook(NativeAlternateHook::PrepareEntry);
    let entry = {
        let state = host.alternate_state();
        state.protocol.save_primary_cursor_blink();
        state
            .screen
            .enter_alternate_screen(save_cursor, clear, state.protocol)
            .expect("inactive alternate screen")
    };
    // Ember's graphics ownership follows the grid, before keyboard ownership.
    host.alternate_hook(NativeAlternateHook::GridSwapped);
    host.alternate_state().protocol.switch_screen();
    host.alternate_hook(NativeAlternateHook::OwnershipChanged { entering: true });
    if let Some(rows) = entry.cleared_rows {
        host.alternate_hook(NativeAlternateHook::EntryCleared { rows });
    }
    true
}

pub fn leave_ember(host: &mut impl NativeAlternateHost, restore_cursor: bool) -> bool {
    if !host.alternate_state().screen.use_alt_buffer {
        return false;
    }
    host.alternate_hook(NativeAlternateHook::PrepareExit);
    let exit = {
        let state = host.alternate_state();
        let exit = state
            .screen
            .leave_alternate_screen(restore_cursor)
            .expect("active alternate screen");
        state.protocol.restore_primary_cursor_blink();
        exit
    };
    host.alternate_hook(NativeAlternateHook::GridSwapped);
    host.alternate_state().protocol.switch_screen();
    host.alternate_hook(NativeAlternateHook::OwnershipChanged { entering: false });
    {
        let state = host.alternate_state();
        *state.global_background = exit.global_background;
        if let Some(autowrap) = exit.restore_autowrap {
            if autowrap {
                state.protocol.modes_mut().insert(7);
            } else {
                state.protocol.modes_mut().remove(&7);
            }
        }
    }
    host.alternate_hook(NativeAlternateHook::Repaint {
        rows: exit.dirty_rows,
    });
    true
}

/// Frost saves its palette/background and primary cursor for all three modes.
/// Clearing and history callbacks observe the switched keyboard stack, empty
/// hyperlink and the old mode bit; the DEC mode is committed only afterward.
pub fn enter_frost(host: &mut impl FrostAlternateHost, mode: u16) -> bool {
    {
        let state = host.frost_alternate_state();
        if state.disabled || state.native.screen.use_alt_buffer {
            return false;
        }
        *state.saved_background = *state.native.global_background;
        state.native.screen.saved_primary_cursor_shape = Some(state.native.screen.cursor_shape);
        state.native.protocol.save_primary_cursor_blink();
        *state.saved_colors = state.colors.clone();
    }
    host.alternate_hook(NativeAlternateHook::PrepareEntry);
    {
        let state = host.alternate_state();
        let autowrap = state.protocol.modes().contains(&7);
        let entered = state
            .screen
            .alternate_screen_controls()
            .enter(true, autowrap);
        debug_assert!(entered);
        state.protocol.switch_screen();
    }
    host.alternate_hook(NativeAlternateHook::OwnershipChanged { entering: true });
    host.alternate_state().screen.current_hyperlink = HyperlinkId::NONE;
    host.alternate_hook(NativeAlternateHook::ClearSelection);
    host.alternate_hook(NativeAlternateHook::ClearAlternate);
    host.alternate_state().protocol.modes_mut().insert(mode);
    true
}

pub fn leave_frost(host: &mut impl FrostAlternateHost, mode: u16) -> bool {
    let Some(exit) = host
        .alternate_state()
        .screen
        .alternate_screen_controls()
        .leave(AlternateRestorePolicy::Frost)
    else {
        return false;
    };
    host.alternate_state().protocol.switch_screen();
    host.alternate_hook(NativeAlternateHook::OwnershipChanged { entering: false });
    host.alternate_hook(NativeAlternateHook::FinalizeAlternate);
    {
        let state = host.alternate_state();
        state.protocol.modes_mut().remove(&mode);
        state.screen.current_hyperlink = HyperlinkId::NONE;
    }
    host.alternate_hook(NativeAlternateHook::ClearSelection);
    {
        let state = host.frost_alternate_state();
        *state.native.global_background = *state.saved_background;
        *state.saved_background = Color::Default;
        if let Some(shape) = state.native.screen.saved_primary_cursor_shape {
            state.native.screen.cursor_shape = shape;
        }
        state.native.protocol.restore_primary_cursor_blink();
        *state.colors = state.saved_colors.clone();
        state.saved_colors.reset_dynamic();
    }
    host.alternate_hook(NativeAlternateHook::Repaint {
        rows: exit.dirty_rows,
    });
    true
}

/// Apply one Ember DEC 47/1047/1049 parameter using the shared xterm clear
/// and cursor rules. The return value reports an actual buffer switch; a
/// repeated 1049 set can clear and repaint the active grid without a switch.
pub fn apply_ember_mode<H: NativeAlternateHost>(host: &mut H, mode: u16, enabled: bool) -> bool {
    apply_xterm_mode(
        host,
        mode,
        enabled,
        NativeModeProfile::Ember,
        |host, background| {
            *host.alternate_state().global_background = background;
        },
    )
}

/// Apply one Frost parameter while retaining its palette and background around
/// an actual alternate session. Disabling future entry never traps an active
/// session. Protocol erases use EntryCleared, bypassing content archival.
pub fn apply_frost_mode<H: FrostAlternateHost>(host: &mut H, mode: u16, enabled: bool) -> bool {
    if enabled {
        let state = host.frost_alternate_state();
        if state.disabled || !matches!(mode, 47 | 1047 | 1049) {
            return false;
        }
        if !state.native.screen.use_alt_buffer {
            *state.saved_background = *state.native.global_background;
            *state.saved_colors = state.colors.clone();
        }
    }
    apply_xterm_mode(
        host,
        mode,
        enabled,
        NativeModeProfile::FrostLegacy,
        |host, _| {
            let state = host.frost_alternate_state();
            *state.native.global_background = *state.saved_background;
            *state.saved_background = Color::Default;
            *state.colors = state.saved_colors.clone();
            state.saved_colors.reset_dynamic();
        },
    )
}

fn apply_xterm_mode<H: NativeAlternateHost>(
    host: &mut H,
    mode: u16,
    enabled: bool,
    profile: NativeModeProfile,
    restore_background: impl FnOnce(&mut H, Color),
) -> bool {
    if !matches!(mode, 47 | 1047 | 1049) {
        return false;
    }
    let frost = profile == NativeModeProfile::FrostLegacy;
    let active = host.alternate_state().screen.use_alt_buffer;
    let switched = enabled != active;
    // A selection names cells in the current screen. Even a repeated 1049
    // invalidates it; a repeated 47 or 1047 set preserves its contents.
    if (!frost && switched) || (enabled && mode == 1049 && active) {
        host.alternate_hook(NativeAlternateHook::ClearSelection);
    }
    if enabled && mode == 1049 {
        let state = host.alternate_state();
        state.screen.save_cursor_state(state.protocol);
    }

    if enabled && switched {
        enter_xterm_native(host, mode, frost);
    }

    // 1047 clears immediately before leaving. 1049 clears on every set,
    // after its save. Neither operation moves the physical cursor.
    if (enabled && mode == 1049) || (!enabled && active && mode == 1047) {
        let state = host.alternate_state();
        state.screen.clear_hosted_alternate_screen();
        let rows = 0..state.screen.grid.rows();
        host.alternate_hook(NativeAlternateHook::EntryCleared { rows });
    }

    if !enabled && switched {
        let background = leave_xterm_native(host, mode, frost);
        restore_background(host, background);
    } else {
        host.alternate_state()
            .protocol
            .set_alternate_aliases(enabled);
    }

    // A reset on primary addresses the primary DECSC slot as well.
    if !enabled && mode == 1049 {
        let state = host.alternate_state();
        state.screen.restore_hosted_cursor_state(state.protocol);
    }
    // A retained alternate grid needs a full repaint on entry even when no
    // rows were erased. 1049 entry already notified the host via EntryCleared.
    if switched && (!enabled || mode != 1049) {
        let rows = 0..host.alternate_state().screen.grid.rows();
        host.alternate_hook(NativeAlternateHook::Repaint { rows });
    }
    switched
}

fn enter_xterm_native(host: &mut impl NativeAlternateHost, mode: u16, frost: bool) {
    host.alternate_hook(NativeAlternateHook::PrepareEntry);
    let state = host.alternate_state();
    state.protocol.save_primary_cursor_blink();
    let hyperlink = state.screen.current_hyperlink;
    state
        .screen
        .enter_xterm_alternate_screen(mode, state.protocol)
        .expect("inactive alternate screen");
    state.screen.switch_hosted_cursor_save_slot();
    if frost {
        // Frost's ownership callback observes the original link.
        state.screen.current_hyperlink = hyperlink;
    } else {
        host.alternate_hook(NativeAlternateHook::GridSwapped);
    }
    host.alternate_state().protocol.switch_screen();
    host.alternate_hook(NativeAlternateHook::OwnershipChanged { entering: true });
    if frost {
        host.alternate_state().screen.current_hyperlink = HyperlinkId::NONE;
        host.alternate_hook(NativeAlternateHook::ClearSelection);
    }
}

fn leave_xterm_native(host: &mut impl NativeAlternateHost, mode: u16, frost: bool) -> Color {
    if !frost {
        host.alternate_hook(NativeAlternateHook::PrepareExit);
    }
    let state = host.alternate_state();
    let hyperlink = state.screen.current_hyperlink;
    let exit = state
        .screen
        .leave_xterm_alternate_screen(mode)
        .expect("active alternate screen");
    state.screen.switch_hosted_cursor_save_slot();
    if frost {
        state.screen.current_hyperlink = hyperlink;
    } else {
        state.protocol.restore_primary_cursor_blink();
        host.alternate_hook(NativeAlternateHook::GridSwapped);
    }
    host.alternate_state().protocol.switch_screen();
    host.alternate_hook(NativeAlternateHook::OwnershipChanged { entering: false });
    if frost {
        host.alternate_hook(NativeAlternateHook::FinalizeAlternate);
    }
    let state = host.alternate_state();
    state.protocol.set_alternate_aliases(false);
    if frost {
        state.screen.current_hyperlink = HyperlinkId::NONE;
        host.alternate_hook(NativeAlternateHook::ClearSelection);
        host.alternate_state()
            .protocol
            .restore_primary_cursor_blink();
    }
    let state = host.alternate_state();
    if let Some(wrap) = exit.restore_autowrap {
        if wrap {
            state.protocol.modes_mut().insert(7);
        } else {
            state.protocol.modes_mut().remove(&7);
        }
    }
    exit.global_background
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::CursorShape;

    #[derive(Debug)]
    struct Observation {
        hook: NativeAlternateHook,
        alternate: bool,
        keyboard: u16,
        hyperlink: HyperlinkId,
        modes: [bool; 3],
        background: Color,
        pen_background: Color,
        autowrap: bool,
        foreground_override: Option<(u8, u8, u8)>,
    }
    struct Host {
        screen: ScreenState,
        protocol: ProtocolState,
        background: Color,
        saved_background: Color,
        colors: DynamicColorState,
        saved_colors: DynamicColorState,
        disabled: bool,
        observations: Vec<Observation>,
    }
    impl Host {
        fn seeded() -> Self {
            let mut screen = ScreenState::new(3, 6);
            screen.current_fg = Color::Indexed(3);
            screen.current_bg = Color::Indexed(4);
            screen.cursor_row = 1;
            screen.cursor_col = 5;
            screen.pending_wrap = true;
            screen.cursor_shape = CursorShape::Underline;
            screen.current_hyperlink = HyperlinkId::from_raw(17);
            let mut protocol = ProtocolState::default();
            protocol.modes_mut().insert(7);
            protocol.push_keyboard_enhancement_flags(17);
            protocol.switch_screen();
            protocol.push_keyboard_enhancement_flags(8);
            protocol.switch_screen();
            let colors = DynamicColorState {
                dynamic_fg: Some((1, 2, 3)),
                ..DynamicColorState::default()
            };
            Self {
                screen,
                protocol,
                background: Color::Indexed(11),
                saved_background: Color::Default,
                colors,
                saved_colors: DynamicColorState::default(),
                disabled: false,
                observations: Vec::new(),
            }
        }
    }
    impl NativeAlternateHost for Host {
        fn alternate_state(&mut self) -> NativeAlternateState<'_> {
            NativeAlternateState {
                screen: &mut self.screen,
                protocol: &mut self.protocol,
                global_background: &mut self.background,
            }
        }
        fn alternate_hook(&mut self, hook: NativeAlternateHook) {
            self.observations.push(Observation {
                hook: hook.clone(),
                alternate: self.screen.use_alt_buffer,
                keyboard: self.protocol.keyboard_enhancement_flags(),
                hyperlink: self.screen.current_hyperlink,
                modes: [47, 1047, 1049].map(|mode| self.protocol.modes().contains(&mode)),
                background: self.background,
                pen_background: self.screen.current_bg,
                autowrap: self.protocol.modes().contains(&7),
                foreground_override: self.colors.dynamic_fg,
            });
            if hook == NativeAlternateHook::ClearAlternate {
                self.screen.erase_screen();
                self.screen.cursor_row = 0;
                self.screen.cursor_col = 0;
            }
        }
    }
    impl FrostAlternateHost for Host {
        fn frost_alternate_state(&mut self) -> FrostAlternateState<'_> {
            FrostAlternateState {
                native: NativeAlternateState {
                    screen: &mut self.screen,
                    protocol: &mut self.protocol,
                    global_background: &mut self.background,
                },
                disabled: self.disabled,
                saved_background: &mut self.saved_background,
                colors: &mut self.colors,
                saved_colors: &mut self.saved_colors,
            }
        }
    }
    #[test]
    fn ember_graphics_precedes_keyboard_and_repaint_observes_restored_pen() {
        let mut host = Host::seeded();
        assert!(enter_ember(&mut host, true, true));
        assert_eq!(
            host.observations
                .iter()
                .map(|s| s.hook.clone())
                .collect::<Vec<_>>(),
            [
                NativeAlternateHook::PrepareEntry,
                NativeAlternateHook::GridSwapped,
                NativeAlternateHook::OwnershipChanged { entering: true },
                NativeAlternateHook::EntryCleared { rows: 0..3 }
            ]
        );
        assert_eq!(host.observations[1].keyboard, 17);
        assert!(host.observations[1].alternate);
        assert_eq!(host.observations[1].hyperlink, HyperlinkId::NONE);
        assert_eq!(host.observations[2].keyboard, 8);
        host.observations.clear();
        host.protocol.modes_mut().remove(&7);
        host.screen.current_bg = Color::Indexed(9);
        host.background = Color::Indexed(9);
        assert!(leave_ember(&mut host, true));
        assert_eq!(
            host.observations
                .iter()
                .map(|s| s.hook.clone())
                .collect::<Vec<_>>(),
            [
                NativeAlternateHook::PrepareExit,
                NativeAlternateHook::GridSwapped,
                NativeAlternateHook::OwnershipChanged { entering: false },
                NativeAlternateHook::Repaint { rows: 0..3 }
            ]
        );
        assert_eq!(host.observations[1].keyboard, 8);
        assert_eq!(host.observations[2].keyboard, 17);
        assert_eq!(host.observations[2].background, Color::Indexed(9));
        assert_eq!(host.observations[2].pen_background, Color::Indexed(4));
        assert!(!host.observations[2].autowrap);
        assert!(host.observations[3].autowrap);
        assert_eq!(host.observations[3].background, Color::Indexed(4));
        assert!(host.protocol.modes().contains(&7));
        assert!(!host.screen.pending_wrap);
        assert_eq!(host.screen.saved_primary_cursor_shape, None);
    }
    #[test]
    fn frost_clear_and_retirement_observe_ordered_modes_links_and_palette() {
        for mode in [47, 1047, 1049] {
            let mut host = Host::seeded();
            assert!(enter_frost(&mut host, mode));
            assert_eq!(
                host.observations
                    .iter()
                    .map(|s| s.hook.clone())
                    .collect::<Vec<_>>(),
                [
                    NativeAlternateHook::PrepareEntry,
                    NativeAlternateHook::OwnershipChanged { entering: true },
                    NativeAlternateHook::ClearSelection,
                    NativeAlternateHook::ClearAlternate
                ]
            );
            assert_eq!(host.observations[1].keyboard, 8);
            assert_eq!(host.observations[1].hyperlink, HyperlinkId::from_raw(17));
            assert_eq!(host.observations[2].hyperlink, HyperlinkId::NONE);
            assert_eq!(host.observations[3].modes, [false; 3]);
            assert!(host.protocol.modes().contains(&mode));
            host.observations.clear();
            host.colors.dynamic_fg = Some((4, 5, 6));
            host.background = Color::Indexed(12);
            host.screen.current_hyperlink = HyperlinkId::from_raw(23);
            host.screen.cursor_shape = CursorShape::Beam;
            host.protocol.modes_mut().remove(&7);
            assert!(leave_frost(&mut host, mode));
            assert_eq!(
                host.observations
                    .iter()
                    .map(|s| s.hook.clone())
                    .collect::<Vec<_>>(),
                [
                    NativeAlternateHook::OwnershipChanged { entering: false },
                    NativeAlternateHook::FinalizeAlternate,
                    NativeAlternateHook::ClearSelection,
                    NativeAlternateHook::Repaint { rows: 0..3 }
                ]
            );
            assert_eq!(host.observations[0].keyboard, 17);
            assert!(!host.observations[0].alternate);
            assert_eq!(host.observations[1].hyperlink, HyperlinkId::from_raw(23));
            let index = [47, 1047, 1049]
                .iter()
                .position(|value| *value == mode)
                .unwrap();
            assert!(host.observations[1].modes[index]);
            assert_eq!(host.observations[2].modes, [false; 3]);
            assert_eq!(host.observations[2].hyperlink, HyperlinkId::NONE);
            assert_eq!(host.observations[2].foreground_override, Some((4, 5, 6)));
            assert_eq!(host.observations[3].foreground_override, Some((1, 2, 3)));
            assert_eq!(host.background, Color::Indexed(11));
            assert_eq!(host.saved_background, Color::Default);
            assert_eq!(host.saved_colors, DynamicColorState::default());
            assert_eq!(host.screen.cursor_shape, CursorShape::Underline);
            assert_eq!(
                host.screen.saved_primary_cursor_shape,
                Some(CursorShape::Underline)
            );
            assert!(host.screen.pending_wrap);
            assert!(!host.protocol.modes().contains(&7));
        }
    }
    #[test]
    fn repeated_and_disabled_transitions_do_not_touch_stacks_saves_or_hooks() {
        let mut host = Host::seeded();
        host.disabled = true;
        assert!(!enter_frost(&mut host, 1049));
        assert!(!leave_frost(&mut host, 1049));
        assert!(host.observations.is_empty());
        assert_eq!(host.protocol.keyboard_enhancement_flags(), 17);
        host.disabled = false;
        assert!(enter_frost(&mut host, 47));
        host.observations.clear();
        let saved = format!("{:?}", host.screen.saved_primary_screen_state);
        assert!(!enter_frost(&mut host, 1049));
        assert!(!enter_ember(&mut host, true, true));
        assert!(host.observations.is_empty());
        assert_eq!(
            format!("{:?}", host.screen.saved_primary_screen_state),
            saved
        );
        assert_eq!(host.protocol.keyboard_enhancement_flags(), 8);
        assert!(!host.protocol.modes().contains(&1049));
        host.disabled = true; // Disabling future entry must not trap an active TUI.
        assert!(leave_frost(&mut host, 47));
        host.observations.clear();
        assert!(!leave_frost(&mut host, 47));
        assert!(!leave_ember(&mut host, true));
        assert!(host.observations.is_empty());
    }

    #[test]
    fn family_transitions_retain_47_and_clear_1047_only_before_swapping_back() {
        for apply in [apply_ember_mode::<Host>, apply_frost_mode::<Host>] {
            let mut host = Host::seeded();
            host.screen.grid[0][0].character = 'P';
            host.screen.scroll_region_top = 1;
            let shape = host.screen.cursor_shape;
            assert!(apply(&mut host, 47, true));
            host.screen.grid[0][0].character = 'A';
            assert!(apply(&mut host, 47, false));
            assert_eq!(host.screen.grid[0][0].character, 'P');
            host.screen.scroll_region_top = 1;
            let position = (host.screen.cursor_row, host.screen.cursor_col);
            assert!(apply(&mut host, 1047, true));
            assert_eq!(host.screen.grid[0][0].character, 'A');
            assert_eq!(host.screen.scroll_region_top, 1);
            host.screen.grid.row_wrapped[0] = true;
            host.observations.clear();
            assert!(!apply(&mut host, 1047, true));
            assert!(host.observations.is_empty());
            assert!(apply(&mut host, 1047, false));
            let clear = host
                .observations
                .iter()
                .find(|o| matches!(o.hook, NativeAlternateHook::EntryCleared { .. }))
                .unwrap();
            assert!(clear.alternate);
            assert_eq!(clear.keyboard, 8);
            assert_eq!(clear.modes, [true; 3]);
            assert!(!host
                .observations
                .iter()
                .any(|o| o.hook == NativeAlternateHook::ClearAlternate));
            assert_eq!(host.screen.grid[0][0].character, 'P');
            assert_eq!(host.screen.cursor_shape, shape);
            assert_eq!(host.screen.scroll_region_top, 1);
            assert_eq!((host.screen.cursor_row, host.screen.cursor_col), position);
            assert!(apply(&mut host, 47, true));
            assert_eq!(host.screen.grid[0][0].character, ' ');
            assert!(!host.screen.grid.row_wrapped[0]);
            assert!(apply(&mut host, 1049, false));
            assert!([47, 1047, 1049]
                .iter()
                .all(|m| !host.protocol.modes().contains(m)));
        }
    }

    #[test]
    fn family_repeated_1049_clears_without_reswapping_or_overwriting_primary_save() {
        for apply in [apply_ember_mode::<Host>, apply_frost_mode::<Host>] {
            let mut host = Host::seeded();
            host.screen.set_cursor_position(2, 4);
            assert!(apply(&mut host, 1049, true));
            host.screen.grid[0][0].character = 'X';
            host.screen.set_cursor_position(3, 3);
            host.screen.grid.row_wrapped[0] = true;
            host.observations.clear();
            assert!(!apply(&mut host, 1049, true));
            assert_eq!(
                host.observations
                    .iter()
                    .map(|o| o.hook.clone())
                    .collect::<Vec<_>>(),
                [
                    NativeAlternateHook::ClearSelection,
                    NativeAlternateHook::EntryCleared { rows: 0..3 }
                ]
            );
            assert_eq!(host.screen.grid[0][0].character, ' ');
            assert!(!host.screen.grid.row_wrapped[0]);
            assert_eq!(host.protocol.keyboard_enhancement_flags(), 8);
            host.screen.set_cursor_position(1, 1);
            host.screen.restore_cursor_state(&mut host.protocol);
            assert_eq!((host.screen.cursor_row, host.screen.cursor_col), (2, 2));
            assert!(apply(&mut host, 1049, false));
            assert_eq!((host.screen.cursor_row, host.screen.cursor_col), (1, 3));
            assert_eq!(host.protocol.keyboard_enhancement_flags(), 17);
            host.screen.set_cursor_position(3, 1);
            host.screen.save_cursor_state(&host.protocol);
            host.screen.set_cursor_position(1, 2);
            assert!(!apply(&mut host, 1049, false));
            assert_eq!((host.screen.cursor_row, host.screen.cursor_col), (2, 0));
        }
    }

    #[test]
    fn frost_family_disabled_admission_and_palette_do_not_block_exit() {
        let mut host = Host::seeded();
        host.disabled = true;
        let palette = host.colors.clone();
        assert!(!apply_frost_mode(&mut host, 1049, true));
        assert!(!apply_frost_mode(&mut host, 999, true));
        assert!(host.observations.is_empty());
        host.disabled = false;
        assert!(apply_frost_mode(&mut host, 1049, true));
        host.colors.dynamic_fg = Some((4, 5, 6));
        host.background = Color::Indexed(8);
        host.disabled = true;
        assert!(apply_frost_mode(&mut host, 1049, false));
        assert_eq!(host.colors, palette);
        assert_eq!(host.background, Color::Indexed(11));
        assert_eq!(host.saved_colors, DynamicColorState::default());
    }

    #[test]
    fn family_mixed_47_and_1049_use_the_same_per_screen_decsc_slots() {
        for apply in [apply_ember_mode::<Host>, apply_frost_mode::<Host>] {
            let mut host = Host::seeded();
            host.screen.set_cursor_position(3, 2);
            assert!(!apply(&mut host, 1049, false));
            assert_eq!((host.screen.cursor_row, host.screen.cursor_col), (0, 0));
            host.screen.set_cursor_position(2, 3);
            host.screen.save_cursor_state(&host.protocol);
            assert!(apply(&mut host, 47, true));
            host.screen.set_cursor_position(3, 4);
            host.screen.save_cursor_state(&host.protocol);
            assert!(!apply(&mut host, 1049, true));
            assert!(apply(&mut host, 1049, false));
            assert_eq!((host.screen.cursor_row, host.screen.cursor_col), (1, 2));
            assert!(apply(&mut host, 47, true));
            host.screen.restore_cursor_state(&mut host.protocol);
            assert_eq!((host.screen.cursor_row, host.screen.cursor_col), (2, 3));
        }
    }
}
