//! Shared motion for terminal transcript canvases.

pub use jterm_runtime::transcript_canvas::CanvasMotion;

#[cfg(test)]
mod tests {
    use super::CanvasMotion;

    fn bounded(position: f64) -> CanvasMotion {
        let mut motion = CanvasMotion::new(position);
        motion.set_bounds(0.0, 10_000.0);
        motion
    }

    #[test]
    fn wheel_is_continuous_and_lands_on_exact_fractional_destination() {
        let mut motion = bounded(120.25);
        motion.scroll_by(54.125);
        assert_eq!(motion.position(), 120.25, "input must not jump the canvas");
        assert_eq!(motion.target(), 174.375);
        let mut previous = motion.position();
        let mut moving_frames = 0;
        for _ in 0..120 {
            let position = motion.advance(1.0 / 120.0);
            assert!(position >= previous && position <= 174.375);
            moving_frames += usize::from(motion.is_animating());
            previous = position;
        }
        assert!(
            moving_frames > 10,
            "a wheel step needs real intermediate frames"
        );
        assert!(!motion.is_animating());
        assert_eq!(motion.position(), 174.375, "never round to a terminal row");
    }

    #[test]
    fn trajectory_is_independent_of_display_refresh_rate() {
        let mut reference = bounded(100.0);
        reference.set_target(500.0);
        reference.advance(0.2);
        for hz in [30, 60, 90, 120, 144, 240] {
            let mut motion = bounded(100.0);
            motion.set_target(500.0);
            let whole = (0.2 * f64::from(hz)).floor() as u32;
            for _ in 0..whole {
                motion.advance(1.0 / f64::from(hz));
            }
            motion.advance(0.2 - f64::from(whole) / f64::from(hz));
            assert!((motion.position() - reference.position()).abs() < 1e-9);
            assert!((motion.velocity() - reference.velocity()).abs() < 1e-8);
        }
    }

    #[test]
    fn precision_input_is_exact_and_cancels_queued_wheel_motion() {
        let mut motion = bounded(500.0);
        motion.scroll_by(108.0);
        motion.advance(1.0 / 60.0);
        let before = motion.position();
        motion.jump_to(before - 0.25);
        assert_eq!(motion.position(), before - 0.25);
        assert!(!motion.is_animating());
        assert_eq!(motion.advance(0.1), before - 0.25);
    }

    #[test]
    fn reversing_wheel_responds_from_the_visible_position() {
        let mut motion = bounded(500.0);
        motion.scroll_by(500.0);
        motion.advance(1.0 / 60.0);
        let before = motion.position();
        motion.scroll_by(-20.0);
        assert_eq!(motion.target(), before - 20.0);
        assert!(motion.advance(1.0 / 120.0) < before);
    }

    #[test]
    fn repeated_live_growth_keeps_position_and_velocity_continuous() {
        let mut motion = bounded(500.0);
        motion.set_target(550.0);
        motion.advance(0.03);
        let position = motion.position();
        let velocity = motion.velocity();
        for target in [560.0, 580.0, 600.0] {
            motion.set_target(target);
            assert_eq!(motion.position(), position);
            assert_eq!(motion.velocity(), velocity);
        }
        assert!(motion.advance(1.0 / 60.0) > position);
    }

    #[test]
    fn unchanged_live_target_does_not_keep_animation_alive() {
        let mut motion = bounded(500.0);
        for _ in 0..240 {
            motion.set_target(550.25);
            motion.advance(1.0 / 120.0);
        }
        assert_eq!(motion.position(), 550.25);
        assert!(!motion.is_animating());
    }

    #[test]
    fn output_below_a_reader_does_not_move_their_position() {
        let mut motion = bounded(500.25);
        motion.set_bounds(0.0, 20_000.0);
        for _ in 0..30 {
            assert_eq!(motion.advance(1.0 / 60.0), 500.25);
        }
        assert!(!motion.is_animating());
    }

    #[test]
    fn user_interruption_stays_put_when_more_output_arrives() {
        let mut motion = bounded(500.0);
        motion.set_target(900.0);
        motion.advance(0.04);
        motion.cancel();
        let reading = motion.position();
        motion.set_bounds(0.0, 30_000.0);
        assert_eq!(motion.advance(0.2), reading);
        assert!(!motion.is_animating());
    }

    #[test]
    fn anchor_rebase_keeps_screen_coordinate_and_pending_distance() {
        let mut motion = bounded(500.25);
        motion.set_target(800.5);
        motion.advance(0.03);
        let anchor_document_y = 600.0;
        let screen_y = anchor_document_y - motion.position();
        let pending = motion.target() - motion.position();
        let velocity = motion.velocity();
        motion.shift(200.0);
        assert!((anchor_document_y + 200.0 - motion.position() - screen_y).abs() < 1e-10);
        assert!((motion.target() - motion.position() - pending).abs() < 1e-10);
        assert_eq!(motion.velocity(), velocity);
    }

    #[test]
    fn prefix_removal_rebases_before_clamping_the_smaller_extent() {
        let mut motion = bounded(9_900.25);
        motion.set_target(9_950.5);
        motion.advance(0.01);
        let before = motion.position();
        let pending = motion.target() - before;
        let velocity = motion.velocity();
        motion.rebase(0.0, 9_000.0, -1_000.0);
        assert_eq!(motion.position(), before - 1_000.0);
        assert_eq!(motion.target(), 8_950.5);
        assert!((motion.target() - motion.position() - pending).abs() < 1e-9);
        assert_eq!(motion.velocity(), velocity);
    }

    #[test]
    fn prefix_insertion_rebases_into_expanded_bounds_without_old_extent_clamp() {
        let mut motion = bounded(9_900.25);
        motion.rebase(0.0, 11_000.0, 1_000.0);
        assert_eq!(motion.position(), 10_900.25);
        assert_eq!(motion.target(), 10_900.25);
        assert!(!motion.is_animating());
    }

    #[test]
    fn rebase_clamps_removed_anchors_and_rejects_invalid_updates_atomically() {
        let mut motion = bounded(10.25);
        motion.rebase(0.0, 9_000.0, -100.0);
        assert_eq!(motion.position(), 0.0);
        assert!(!motion.is_animating());
        for (lower, upper, delta) in [
            (100.0, 0.0, 10.0),
            (f64::NAN, 1.0, 10.0),
            (0.0, f64::INFINITY, 10.0),
            (0.0, 1.0, f64::NAN),
        ] {
            motion.rebase(lower, upper, delta);
            assert_eq!(motion.position(), 0.0);
            assert_eq!(motion.target(), 0.0);
        }
        motion.jump_to(8_999.25);
        assert_eq!(
            motion.position(),
            8_999.25,
            "invalid update must retain bounds"
        );
    }

    #[test]
    fn rebased_animation_matches_untrimmed_trajectory_at_each_frame() {
        let mut reference = bounded(9_000.25);
        reference.set_target(9_700.5);
        let mut trimmed = reference.clone();
        for frame in 0..120 {
            if frame == 3 {
                trimmed.rebase(0.0, 9_000.0, -1_000.0);
            }
            let reference_position = reference.advance(1.0 / 120.0);
            let trimmed_position = trimmed.advance(1.0 / 120.0);
            let delta = if frame >= 3 { 1_000.0 } else { 0.0 };
            assert!((reference_position - trimmed_position - delta).abs() < 1e-9);
            assert_eq!(reference.is_animating(), trimmed.is_animating());
        }
    }

    #[test]
    fn collapsing_content_clamps_both_position_and_destination() {
        let mut motion = bounded(500.0);
        motion.set_target(900.0);
        motion.advance(0.1);
        motion.set_bounds(0.0, 300.0);
        assert_eq!(motion.position(), 300.0);
        assert_eq!(motion.target(), 300.0);
        assert!(!motion.is_animating());
    }

    #[test]
    fn shortened_destination_never_overshoots_with_old_velocity() {
        let mut motion = bounded(100.0);
        motion.set_target(1_000.0);
        motion.advance(0.04);
        let destination = motion.position() + 0.125;
        motion.set_target(destination);
        for _ in 0..120 {
            assert!(motion.advance(1.0 / 120.0) <= destination);
        }
        assert_eq!(motion.position(), destination);
        assert!(!motion.is_animating());
    }

    #[test]
    fn no_overscroll_accumulates_at_document_boundaries() {
        let mut motion = bounded(0.0);
        for _ in 0..100 {
            motion.scroll_by(-54.0);
            motion.advance(1.0 / 60.0);
        }
        assert!(!motion.is_animating());
        motion.scroll_by(54.0);
        assert_eq!(motion.target(), 54.0);
        assert!(motion.advance(1.0 / 60.0) > 0.0);
    }

    #[test]
    fn reduced_motion_and_resumed_tabs_do_not_replay_old_animations() {
        let mut motion = bounded(100.0);
        motion.set_target(500.25);
        motion.set_reduced_motion(true);
        assert_eq!(motion.position(), 500.25);
        motion.scroll_by(54.0);
        assert_eq!(motion.position(), 554.25);
        assert!(!motion.is_animating());
        motion.set_reduced_motion(false);
        motion.set_target(1_000.25);
        assert_eq!(motion.advance(10.0), 1_000.25);
        assert!(!motion.is_animating());
    }

    #[test]
    fn independent_panes_never_exchange_momentum() {
        let mut first = bounded(100.0);
        let mut second = bounded(500.25);
        first.scroll_by(108.0);
        first.advance(0.04);
        second.advance(0.04);
        assert!(first.is_animating());
        assert_eq!(second.position(), 500.25);
        assert!(!second.is_animating());
    }

    #[test]
    fn nonfinite_input_and_invalid_layout_do_not_poison_the_canvas() {
        let mut motion = bounded(100.25);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            motion.set_target(bad);
            motion.jump_to(bad);
            motion.scroll_by(bad);
            motion.shift(bad);
            motion.set_bounds(0.0, bad);
            assert_eq!(motion.advance(bad), 100.25);
        }
        motion.set_bounds(500.0, 100.0);
        motion.scroll_by(10.0);
        assert_eq!(motion.target(), 110.25);
        assert_eq!(motion.advance(-1.0), 100.25);
        assert!(motion.advance(0.01).is_finite());
    }

    #[test]
    fn enormous_finite_deltas_saturate_without_overflow() {
        let mut motion = bounded(100.0);
        motion.scroll_by(f64::MAX);
        assert_eq!(motion.target(), 10_000.0);
        assert!(motion.advance(0.01).is_finite());
        motion.scroll_by(-f64::MAX);
        assert_eq!(motion.target(), 0.0);
        assert!(motion.advance(0.01).is_finite());
    }
}
