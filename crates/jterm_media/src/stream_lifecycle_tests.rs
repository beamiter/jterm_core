use super::*;

fn claimed_raster() -> InlineRaster {
    let mut header = STREAM_MAGIC.to_vec();
    header.extend(1u64.to_be_bytes());
    header.extend([0, 0, 0, 0, 0, 1, 0, 1, 24, 1]);
    let raster = open(&header, crate::MAX_MEDIA_PIXELS_BYTES).unwrap();
    // Exercise the public sampling paths without starting any external tools.
    drop(take_stream_input(&raster).unwrap());
    raster
}

#[test]
fn a_fast_reattach_cannot_reopen_the_audio_gate_or_accept_late_stats() {
    let raster = claimed_raster();
    let player = &stream(&raster).unwrap().player;
    let now = Instant::now();
    stop_stream_audio(&raster);
    sample_stream(&raster, now, false).unwrap();
    assert!(matches!(
        player.state.lock().unwrap().owner,
        AudioLease::Unclaimed
    ));
    preroll_stream(&raster, now).unwrap();
    {
        let mut state = player.state.lock().unwrap();
        assert!(matches!(state.owner, AudioLease::Active(_)));
        state.awaiting_audio = true;
        state.queue.push_back(Frame {
            index: 1,
            rgba: Arc::new(vec![11; 4]),
        });
    }
    stop_stream_audio(&raster);
    assert_eq!(preroll_stream(&raster, now).unwrap().index, 1);
    assert!(player.state.lock().unwrap().origin.is_none());
    assert_eq!(sample_stream(&raster, now, true).unwrap().index, 1);
    player.audio_clock(&b"0.55 M-A: 0\r"[..], 0, (now, Duration::ZERO));
    let mut state = player.state.lock().unwrap();
    assert!(matches!(state.owner, AudioLease::Released));
    assert!(!state.awaiting_audio && state.audio.is_none());
    assert_eq!(state.position(now + POLL), POLL);
}

#[test]
fn late_renewal_before_supervisor_wakes_preserves_the_device_position() {
    let player = Player::new(4, 24);
    let mut state = player.state.lock().unwrap();
    let start = Instant::now();
    state.owner = AudioLease::Active(start);
    state.current.index = 1;
    state.origin = Some((start, Duration::ZERO));
    state.awaiting_audio = true;
    state.audio = Some((start + LEASE - POLL, Duration::from_secs(4)));
    state.visible = start + LEASE;
    player.renew_audio(&mut state);
    assert!(matches!(state.owner, AudioLease::Released));
    assert_eq!(
        state.position(start + LEASE + POLL),
        Duration::from_secs(4) + POLL * 2
    );
}

#[test]
fn audio_pipe_failure_releases_the_startup_wait_without_a_clock_jump() {
    for elapsed in [POLL, AUDIO_START + POLL] {
        let player = Player::new(4, 24);
        let start = Instant::now() - elapsed;
        {
            let mut state = player.state.lock().unwrap();
            state.owner = AudioLease::Active(start);
            state.current.index = 1;
            state.awaiting_audio = true;
            state.origin = Some((start, Duration::ZERO));
        }
        player.audio_clock(io::empty(), 0, (start, Duration::ZERO));
        let mut state = player.state.lock().unwrap();
        assert!(!state.awaiting_audio);
        let (at, pts) = state.origin.unwrap();
        assert_eq!(pts, at.duration_since(start).saturating_sub(AUDIO_START));
        assert_eq!(state.position(at + POLL), pts + POLL);
    }
}

#[test]
fn supervisor_handles_eof_before_wait_and_does_not_discard_the_final_frame() {
    let player = Player::new(4, 24);
    player.frames(&[7; 4][..], 4);
    player.supervise(None);
    player.cancel();
    let last = player.state.lock().unwrap().present(Instant::now());
    assert_eq!(last.index, 1);
    assert_eq!(last.next_in, None);
}

#[test]
fn draining_after_eof_keeps_samples_but_releases_retired_surfaces() {
    let player = Player::new(4, 24);
    player.frames(&b"abcdefgh"[..], 4);
    player.cancel();
    let mut state = player.state.lock().unwrap();
    let now = Instant::now();
    let first = state.present(now);
    let last = state.present(now + Duration::from_secs(1));
    assert_eq!(last.rgba.as_slice(), b"efgh");
    assert_eq!(last.next_in, None);
    assert_eq!(first.rgba.as_slice(), b"abcd");
    assert_eq!(Arc::strong_count(&first.rgba), 1);
    assert!(state.spare.is_none());
}

#[test]
fn supervisor_wakes_on_cancel_or_eof() {
    for cancel in [true, false] {
        let player = Arc::new(Player::new(4, 24));
        let owner = player.clone();
        let (send, receive) = std::sync::mpsc::channel();
        let worker = thread::spawn(move || {
            owner.supervise(None);
            send.send(()).unwrap();
        });
        assert!(receive.recv_timeout(POLL).is_err());
        if cancel {
            player.cancel();
        } else {
            player.frames(io::empty(), 4);
        }
        receive.recv_timeout(Duration::from_secs(2)).unwrap();
        worker.join().unwrap();
    }
}

#[test]
fn partial_startup_closes_both_idle_inputs_before_joining_workers() {
    let player = Player::new(4, 24);
    let (source, video) = Ingress::open(8);
    let audio = video.audio_reader();
    let (send, receive) = std::sync::mpsc::channel();
    thread::scope(|scope| {
        let shutdown = Shutdown {
            player: &player,
            ingress: video.ingress(),
        };
        for input in [video, audio] {
            let send = send.clone();
            let player = &player;
            scope.spawn(move || {
                feed_pipe(player, input, io::sink());
                send.send(()).unwrap();
            });
        }
        let early = receive.recv_timeout(POLL);
        drop(shutdown);
        let first = receive.recv_timeout(Duration::from_secs(2));
        let second = receive.recv_timeout(Duration::from_secs(2));
        // Avoid stranding the test scope if the shutdown wakeup regresses.
        source.close();
        assert!(early.is_err() && first.is_ok() && second.is_ok());
    });
    assert!(player.stopped());
    assert!(player.state.lock().unwrap().ended);
    assert_eq!(Arc::strong_count(&source), 1);
}

#[test]
fn split_panes_and_retained_frames_keep_a_single_audio_owner_until_hidden() {
    let raster = claimed_raster();
    let player = &stream(&raster).unwrap().player;
    let mut visible = VisibleStreamAudio::default();
    sample_stream(&raster, Instant::now(), true).unwrap();
    visible.mark(1, &raster);
    visible.mark(1, &raster);
    visible.mark(2, &raster);
    visible.finish_frame();
    visible.mark(2, &raster);
    visible.finish_frame();
    visible.hold(&2);
    visible.finish_frame();
    assert!(matches!(
        player.state.lock().unwrap().owner,
        AudioLease::Active(_)
    ));
    assert!(!visible.is_empty());
    visible.hold(&1);
    visible.finish_frame();
    assert!(visible.is_empty());
    assert!(matches!(
        player.state.lock().unwrap().owner,
        AudioLease::Suspended(_)
    ));
    sample_stream(&raster, Instant::now(), true).unwrap();
    assert!(matches!(
        player.state.lock().unwrap().owner,
        AudioLease::Active(_)
    ));
}

#[test]
fn visibility_tracks_allocations_across_id_reuse_and_window_drop() {
    let first = claimed_raster();
    let second = claimed_raster();
    let player = &stream(&first).unwrap().player;
    let replacement = &stream(&second).unwrap().player;
    let mut visible = VisibleStreamAudio::default();
    sample_stream(&first, Instant::now(), true).unwrap();
    visible.mark((), &first);
    visible.finish_frame();
    assert_eq!(Arc::strong_count(player), 1);
    sample_stream(&second, Instant::now(), true).unwrap();
    visible.mark((), &second);
    visible.finish_frame();
    assert!(matches!(
        player.state.lock().unwrap().owner,
        AudioLease::Suspended(_)
    ));
    assert!(matches!(
        replacement.state.lock().unwrap().owner,
        AudioLease::Active(_)
    ));
    drop(visible);
    assert!(matches!(
        replacement.state.lock().unwrap().owner,
        AudioLease::Released
    ));
}

#[test]
fn only_a_visible_owner_resumes_and_old_device_eof_cannot_stop_the_new_one() {
    let raster = claimed_raster();
    let player = &stream(&raster).unwrap().player;
    let now = Instant::now();
    sample_stream(&raster, now, true).unwrap();
    {
        let mut state = player.state.lock().unwrap();
        state.origin = Some((now, Duration::ZERO));
        state.current.index = 24;
        state.awaiting_audio = true;
        state.audio = Some((now, Duration::from_secs(1)));
    }
    suspend_stream_audio(&raster);
    suspend_stream_audio(&raster);
    sample_stream(&raster, now, false).unwrap();
    preroll_stream(&raster, now).unwrap();
    {
        let mut state = player.state.lock().unwrap();
        assert!(matches!(state.owner, AudioLease::Suspended(_)));
        assert_eq!(state.generation, 1);
        assert!(!state.awaiting_audio && state.audio.is_none());
        assert_eq!(state.position(now + IDLE), Duration::from_secs(1) + IDLE);
    }
    sample_stream(&raster, now, true).unwrap();
    player.audio_clock(&b"0.02 M-A: 0\r"[..], 0, (now, Duration::ZERO));
    {
        let state = player.state.lock().unwrap();
        assert!(matches!(state.owner, AudioLease::Active(_)));
        assert!(state.audio.is_none());
    }
    suspend_stream_audio(&raster);
    stop_stream_audio(&raster);
    sample_stream(&raster, now, true).unwrap();
    assert!(matches!(
        player.state.lock().unwrap().owner,
        AudioLease::Released
    ));
}

#[test]
fn hidden_stream_needs_progress_and_cannot_bypass_the_hidden_deadline() {
    let player = Player::new(4, 24);
    let mut state = player.state.lock().unwrap();
    let start = Instant::now();
    state.current.index = 1;
    state.owner = AudioLease::Suspended(start);
    state.visible = start;
    state.progress = start;
    assert!(state.idle_remaining(start + IDLE).is_zero());
    state.progress = start + IDLE;
    assert!(!state.idle_remaining(start + IDLE).is_zero());
    state.visible = start + HIDDEN; // A mirror still sees the video.
    state.progress = state.visible;
    assert!(state.idle_remaining(state.visible).is_zero());
    player.renew_audio(&mut state);
    assert!(matches!(state.owner, AudioLease::Released));
}

#[test]
fn discarded_pass_defers_revocation_until_the_next_complete_frame() {
    let prior = claimed_raster();
    let partial = claimed_raster();
    let active = |raster| {
        matches!(
            stream(raster).unwrap().player.state.lock().unwrap().owner,
            AudioLease::Active(_)
        )
    };
    let mut visible = VisibleStreamAudio::default();
    sample_stream(&prior, Instant::now(), true).unwrap();
    visible.mark((), &prior);
    visible.finish_frame();
    sample_stream(&partial, Instant::now(), true).unwrap();
    visible.mark((), &partial);
    visible.discard_frame();
    assert!(active(&prior) && active(&partial));
    visible.mark((), &prior);
    visible.finish_frame();
    assert!(active(&prior) && !active(&partial));
}

#[test]
fn holding_a_pane_keeps_only_its_last_completed_placements() {
    let painted = claimed_raster();
    let moved = claimed_raster();
    let new = claimed_raster();
    let mut visible = VisibleStreamAudio::default();
    for (pane, raster) in [(1, &painted), (2, &moved)] {
        sample_stream(raster, Instant::now(), true).unwrap();
        visible.mark(pane, raster);
    }
    visible.finish_frame();
    // The layout was retried twice. Neither attempt replaced pane 1.
    for raster in [&moved, &new] {
        sample_stream(raster, Instant::now(), true).unwrap();
        visible.mark(1, raster);
        visible.discard_frame();
    }
    visible.hold(&1);
    visible.finish_frame();
    let lease = |raster| stream(raster).unwrap().player.state.lock().unwrap().owner;
    assert!(matches!(lease(&painted), AudioLease::Active(_)));
    assert!(matches!(lease(&moved), AudioLease::Suspended(_)));
    assert!(matches!(lease(&new), AudioLease::Suspended(_)));
}

#[test]
fn audio_headroom_preserves_small_and_budget_constrained_admission() {
    let cap = |pixels, fps, sound| ingress_capacity(pixels, fps, sound, 32 * MIB).unwrap();
    assert_eq!(cap(320 * 180, 24, true), 2 * MIB);
    assert_eq!(cap(640 * 360, 24, false), 2 * MIB);
    assert_eq!(cap(640 * 360, 24, true), 640 * 360 * 24);
    assert_eq!(cap(1280 * 720, 60, true), 6 * MIB);
    assert_eq!(ingress_capacity(640 * 360, 24, true, 2 * MIB - 1), None);
    assert_eq!(
        ingress_capacity(640 * 360, 24, true, 2 * MIB + 31),
        Some(2 * MIB + 31)
    );

    let mut data = STREAM_MAGIC.to_vec();
    data.extend(1u64.to_be_bytes());
    data.extend(0u32.to_be_bytes());
    data.extend(1280u16.to_be_bytes());
    data.extend(720u16.to_be_bytes());
    data.extend([60, 1]);
    let base = 7 * (1280 * 720 * 4) + MIB;
    let minimum = base + MIN_INGRESS;
    assert!(open(&data, minimum - 1).is_none());
    for budget in [minimum, crate::MAX_MEDIA_PIXELS_BYTES] {
        let raster = open(&data, budget).unwrap();
        let stats = stream_ingress_stats(&raster).unwrap();
        assert_eq!(raster.retained_bytes(), base + stats.capacity_bytes);
        assert!(raster.retained_bytes() <= budget);
        assert_eq!(stats.high_water_bytes, 0);
        assert!(!stats.rejected);
    }
}
