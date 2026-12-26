//! Device-clock probe. Only exercised with the explicit SDL disk driver.
//! This compares presented video PTS with the player's observed clock,
//! not the disk file length (which includes queued output).
use super::*;
use jterm_engine::terminal::RasterStream;

fn fixture() -> InlineRaster {
    assert_eq!(std::env::var("SDL_AUDIODRIVER").as_deref(), Ok("disk"));
    assert_eq!(std::env::var("JTERM_MEDIA_AUDIO").as_deref(), Ok("1"));
    let path = std::env::var_os("JTERM_BENCH_MATROSKA").unwrap();
    let data = std::fs::read(path).unwrap();
    let mut header = STREAM_MAGIC.to_vec();
    header.extend(1u64.to_be_bytes());
    header.extend([0, 0, 0, 0, 1, 64, 0, 180, 24, 1]);
    let image = open(&header, crate::MAX_MEDIA_PIXELS_BYTES).unwrap();
    let media = stream(&image).unwrap();
    let mut seq = 1;
    for chunk in data.chunks(512) {
        assert!(media.push(seq, chunk));
        seq += 1;
    }
    assert!(media.push(seq, &[]));
    image
}

#[test]
#[ignore = "needs ffplay, SDL disk output and the fixture from scripts/stream-resilience.py"]
fn reported_audio_clock_after_an_interrupted_render_loop() {
    let image = fixture();
    let media = stream(&image).unwrap();
    if let Ok(ms) = std::env::var("JTERM_BENCH_PREROLL_MS") {
        let hold = Duration::from_millis(ms.parse().unwrap());
        assert!(hold > Duration::ZERO && hold <= Duration::from_secs(30));
        let sink = std::env::var_os("SDL_DISKAUDIOFILE").unwrap();
        let start = Instant::now();
        let first = loop {
            let frame = preroll_stream(&image, Instant::now()).unwrap();
            if frame.index != 0 {
                break frame;
            }
            assert!(frame.next_in.is_some() && start.elapsed() < IDLE);
            thread::sleep(POLL);
        };
        assert_eq!(first.index, 1);
        let ready = Instant::now();
        while ready.elapsed() < hold {
            let frame = preroll_stream(&image, Instant::now()).unwrap();
            assert!(Arc::ptr_eq(&frame.rgba, &first.rgba));
            thread::sleep(POLL);
        }
        {
            let state = media.player.state.lock().unwrap();
            assert!(state.origin.is_none() && state.audio.is_none());
            assert!(state.awaiting_audio && !state.ended);
        }
        let written = match std::fs::metadata(sink) {
            Ok(meta) => meta.len(),
            Err(err) if err.kind() == io::ErrorKind::NotFound => 0,
            Err(err) => panic!("reading SDL output size: {err}"),
        };
        println!(
            "preroll_ms={} frame={} pcm_bytes_before_start={written}",
            ready.elapsed().as_millis(),
            first.index
        );
        assert_eq!(written, 0, "use a fresh SDL_DISKAUDIOFILE for this probe");
    }
    let begin = Instant::now();
    let mut paused = false;
    let mut resumed = None;
    let mut recovered = None;
    let mut skew_us = vec![];
    let mut last = 0;
    let mut late = 0;
    let mut no_observation = 0;
    let mut after = 0;
    loop {
        assert!(begin.elapsed() < Duration::from_secs(55));
        let now = Instant::now();
        let sample = sample_stream(&image, now, true).unwrap();
        if sample.index > last {
            last = sample.index;
            let state = media.player.state.lock().unwrap();
            if let Some((observed, audio_pts)) = state.audio {
                let age = now.saturating_duration_since(observed);
                if age <= Duration::from_millis(250) {
                    let position = audio_pts + age;
                    let error = state.pts(last).abs_diff(position);
                    skew_us.push(error.as_micros());
                    if let Some(at) = resumed {
                        after += 1;
                        if error < Duration::from_millis(84) && recovered.is_none() {
                            recovered = Some(now.duration_since(at).as_millis());
                        }
                    }
                } else {
                    late += 1;
                }
            } else {
                no_observation += 1;
            }
        }
        if !paused && last >= 48 {
            paused = true;
            thread::sleep(Duration::from_millis(2500));
            resumed = Some(Instant::now());
        }
        match sample.next_in {
            Some(wait) => thread::sleep(wait.min(Duration::from_millis(6))),
            None => break,
        }
    }
    skew_us.sort_unstable();
    println!("last_frame={last} measured={} after_stall={after} stale={late} no_clock={no_observation} recovery_ms={recovered:?}",skew_us.len());
    assert!(skew_us.len() > 24 && after > 12);
    println!(
        "absolute_pts_error_us median={} p95={} max={}",
        skew_us[skew_us.len() / 2],
        skew_us[(skew_us.len() * 95).div_ceil(100) - 1],
        skew_us.last().unwrap()
    );
    assert!(recovered.is_some());
    assert!(last >= 24 * 7);
}

#[test]
#[ignore = "needs ffplay, a fresh SDL disk output and the fixture from scripts/stream-resilience.py"]
fn detach_during_preroll_never_opens_the_device() {
    let image = fixture();
    let player = &stream(&image).unwrap().player;
    let sink = std::env::var_os("SDL_DISKAUDIOFILE").unwrap();
    let start = Instant::now();
    loop {
        let sample = preroll_stream(&image, Instant::now()).unwrap();
        if sample.index != 0 {
            break;
        }
        assert!(sample.next_in.is_some() && start.elapsed() < IDLE);
        thread::sleep(POLL);
    }
    // Give a prebuffered decoder time to fill its pipe without a draw.
    thread::sleep(Duration::from_millis(300));
    {
        let state = player.state.lock().unwrap();
        assert!(state.origin.is_none() && state.pcm_progress.is_none());
        assert!(state.awaiting_audio && state.device.is_none());
    }
    stop_stream_audio(&image);
    let last = loop {
        let sample = sample_stream(&image, Instant::now(), true).unwrap();
        let Some(delay) = sample.next_in else {
            break sample.index;
        };
        assert!(start.elapsed() < Duration::from_secs(75));
        thread::sleep(delay.min(POLL));
    };
    assert!(last >= 24 * 7);
    assert_eq!(stream_audio_frames(&image), Some((0, 0)));
    assert!(!std::path::Path::new(&sink).try_exists().unwrap());
    let state = player.state.lock().unwrap();
    assert!(matches!(state.owner, AudioLease::Released));
    assert!(state.device.is_none() && state.audio.is_none());
}

#[test]
#[ignore = "needs ffplay, a fresh SDL disk output and the fixture from scripts/stream-resilience.py"]
fn detach_and_immediate_resample_stop_pcm_but_keep_video_running() {
    let image = fixture();
    let media = stream(&image).unwrap();
    let sink = std::env::var_os("SDL_DISKAUDIOFILE").unwrap();
    let written = || match std::fs::metadata(&sink) {
        Ok(meta) => meta.len(),
        Err(err) if err.kind() == io::ErrorKind::NotFound => 0,
        Err(err) => panic!("reading SDL output size: {err}"),
    };
    assert_eq!(written(), 0);
    let start = Instant::now();
    let detached_at = loop {
        let frame = sample_stream(&image, Instant::now(), true).unwrap();
        if frame.index >= 12 && written() > 0 && media.player.state.lock().unwrap().audio.is_some()
        {
            break frame.index;
        }
        assert!(frame.next_in.is_some() && start.elapsed() < IDLE);
        thread::sleep(POLL);
    };
    let before = written();
    stop_stream_audio(&image);
    let mut frame = sample_stream(&image, Instant::now(), true).unwrap();
    let detached = Instant::now();
    let mut settled = None;
    while let Some(delay) = frame.next_in {
        if settled.is_none() && detached.elapsed() >= Duration::from_secs(1) {
            settled = Some(written());
        }
        assert!(start.elapsed() < Duration::from_secs(75));
        thread::sleep(delay.min(POLL));
        frame = sample_stream(&image, Instant::now(), true).unwrap();
    }
    let after = written();
    println!(
        "detach_frame={detached_at} last_frame={} pcm_at_detach={before} pcm_at_end={after}",
        frame.index
    );
    assert!(frame.index > detached_at + 48);
    assert_eq!(settled, Some(after));
    let state = media.player.state.lock().unwrap();
    assert!(matches!(state.owner, AudioLease::Released));
    assert!(state.audio.is_none() && !state.awaiting_audio);
}

#[test]
#[ignore = "needs ffplay, a fresh SDL disk output and the fixture from scripts/stream-resilience.py"]
fn hiding_and_returning_resumes_only_the_owner_at_the_live_position() {
    let image = fixture();
    let player = &stream(&image).unwrap().player;
    let hide = Duration::from_millis(
        std::env::var("JTERM_BENCH_HIDE_MS").map_or(1400, |value| value.parse().unwrap()),
    );
    assert!((Duration::from_secs(1)..=Duration::from_secs(30)).contains(&hide));
    let sink = std::env::var_os("SDL_DISKAUDIOFILE").unwrap();
    let written = || match std::fs::metadata(&sink) {
        Ok(meta) => meta.len(),
        Err(err) if err.kind() == io::ErrorKind::NotFound => 0,
        Err(err) => panic!("reading SDL output size: {err}"),
    };
    assert_eq!(written(), 0);
    let start = Instant::now();
    let mut visible = VisibleStreamAudio::default();
    visible.mark((), &image);
    visible.finish_frame();
    let first = loop {
        let frame = sample_stream(&image, Instant::now(), true).unwrap();
        if frame.index >= 16 && written() > 0 && player.state.lock().unwrap().audio.is_some() {
            break frame.index;
        }
        assert!(frame.next_in.is_some() && start.elapsed() < IDLE);
        thread::sleep(POLL);
    };

    let hidden_at = Instant::now();
    visible.finish_frame();
    while player.state.lock().unwrap().device.is_some() {
        assert!(hidden_at.elapsed() < AUDIO_START, "device did not close");
        thread::sleep(POLL);
    }
    let settled = written();
    assert!(settled > 0);
    // Let the ordinary visibility watchdog elapse for a long hidden test.
    // Neither mirror sampling nor a fresh pre-roll may restart sound.
    thread::sleep(hide);
    let mirror = sample_stream(&image, Instant::now(), false).unwrap();
    assert!(mirror.index > first + 10);
    preroll_stream(&image, Instant::now()).unwrap();
    thread::sleep(Duration::from_millis(150));
    assert_eq!(written(), settled);
    {
        let state = player.state.lock().unwrap();
        assert!(matches!(state.owner, AudioLease::Suspended(_)));
        assert!(state.device.is_none() && state.audio.is_none());
    }
    visible.mark((), &image);
    visible.finish_frame();
    let returning = Instant::now();
    let mut resumed = None;
    let mut head = None;
    let mut resumed_samples = 0;
    let last = loop {
        let now = Instant::now();
        let frame = sample_stream(&image, now, true).unwrap();
        if let Some((at, pts)) = player.state.lock().unwrap().audio {
            if resumed.is_none() {
                assert!(
                    pts >= Duration::from_secs_f64((mirror.index - 1) as f64 / 24.0)
                        .saturating_sub(Duration::from_millis(100))
                );
                resumed = Some((returning.elapsed(), pts));
                head = Some(written());
            }
            if now.saturating_duration_since(at) < Duration::from_millis(150) {
                resumed_samples += 1;
            }
        }
        let Some(delay) = frame.next_in else {
            break frame.index;
        };
        assert!(start.elapsed() < Duration::from_secs(75));
        thread::sleep(delay.min(POLL));
    };
    let (wait, pts) = resumed.expect("visible owner never got a new device clock");
    assert!(wait < AUDIO_START && resumed_samples >= 10);
    assert!(last > mirror.index + 24);
    assert!(written() > head.unwrap() + 48000 * 4);
    let (source, output) = stream_audio_frames(&image).unwrap();
    assert!(output > 48000 && source >= output);
    println!(
        "hide_frame={first} hidden_pcm={settled} mirror_frame={} resume_ms={} first_audio_pts_ms={} last_frame={last} resumed_pcm={} source={source} output={output}",
        mirror.index, wait.as_millis(), pts.as_millis(), written()
    );
}
