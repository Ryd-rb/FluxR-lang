//! Headless fixed-step CPU timings for a caller-supplied checked 2D application.
use fluxr::ui::live::{LiveUi, game::FrameInput};
use std::{env, error::Error, hint::black_box, time::Instant};

fn measure(label: &str, source: &str, frames: usize, active: bool) -> Result<(), Box<dyn Error>> {
    let mut app = LiveUi::from_source(source)?;
    app.start_game()?;
    let (mut steps, mut draws) = (Vec::with_capacity(frames), Vec::with_capacity(frames));
    let warmup = 60;
    for i in 0..frames + warmup {
        let input = FrameInput {
            dt: 1.0 / 60.0,
            width: 900.0,
            height: 670.0,
            mouse_x: 450.0,
            mouse_y: 100.0,
            up: active && i / 120 % 2 == 0,
            right: active && i / 120 % 2 == 1,
            mouse_down: active,
            mouse_active: active,
            ..Default::default()
        };
        let start = Instant::now();
        app.step_game(input)?;
        let step = start.elapsed().as_nanos();
        let start = Instant::now();
        // Present halfway between ticks, as on a 120 Hz display.
        let commands = app.draw_game_at(input, 0.5 / 60.0)?;
        black_box(&commands);
        let draw = start.elapsed().as_nanos();
        if i >= warmup {
            steps.push(step);
            draws.push(draw);
        }
    }
    for (stage, mut times) in [("step", steps), ("draw program", draws)] {
        times.sort_unstable();
        let at = |pct: usize| times[(times.len() * pct).div_ceil(100) - 1] as f64 / 1000.0;
        println!(
            "{label} {stage}: median {:.1} µs, p95 {:.1} µs, p99 {:.1} µs ({frames} samples, {warmup} warmups)",
            at(50),
            at(95),
            at(99)
        );
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    let Ok(path) = env::var("FLUXR_2D_SAMPLE") else {
        println!("Set FLUXR_2D_SAMPLE to a checked application source path to measure it.");
        return Ok(());
    };
    let frames = env::var("FLUXR_2D_STEPS")
        .unwrap_or_else(|_| "600".into())
        .parse()?;
    if !(1..=36000).contains(&frames) {
        return Err("FLUXR_2D_STEPS must be 1..=36000".into());
    }
    use std::io::Read;
    let limit = fluxr::ui::language::MAX_APPLICATION_SOURCE_BYTES as u64;
    let mut source = String::new();
    std::fs::File::open(path)?
        .take(limit + 1)
        .read_to_string(&mut source)?;
    measure("idle input", &source, frames, false)?;
    measure("moving pointer fire", &source, frames, true)
}
