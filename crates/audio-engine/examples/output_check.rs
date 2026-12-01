//! Opens the default output device and runs the device callback against it
//! for two seconds, then prints what happened. A check by hand that the
//! device layer works on a machine; not a test.
//!
//! Usage: cargo run -p softaux-audio-engine --example output_check [-- --tone]
//!
//! Without `--tone` it plays silence, so nothing is heard. With it, a quiet
//! 440 Hz tone.

use std::sync::Arc;
use std::time::{Duration, Instant};

use softaux_audio_engine::output::{
    DEFAULT_BUFFER, DeviceCallback, OutputControls, rendered_buffer_frames,
};
use softaux_audio_engine::output_device::{IDLE_CLOSE, OutputDevice};
use softaux_platform::audio_device::{DeviceChoice, StreamCallbacks, default_host};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let tone = std::env::args().any(|argument| argument == "--tone");

    let host = default_host();
    println!("backend: {}", host.backend());
    for device in host.output_devices()? {
        println!(
            "device: {}{}",
            device.name,
            if device.is_default { " (default)" } else { "" }
        );
    }

    let controls = Arc::new(OutputControls::new(0.1));
    let (handoff, receive) = std::sync::mpsc::channel();
    let mut device = OutputDevice::new(host, DeviceChoice::Default, IDLE_CLOSE);
    let format = {
        let controls = Arc::clone(&controls);
        device.open(Box::new(move |format| {
            let frames = rendered_buffer_frames(format.sample_rate, DEFAULT_BUFFER);
            let (rendered, consumer) = rtrb::RingBuffer::new(frames * usize::from(format.channels));
            let (producer, events) = rtrb::RingBuffer::new(64);
            let _ = handoff.send((rendered, events));
            StreamCallbacks {
                render: Box::new(DeviceCallback::new(
                    consumer,
                    producer,
                    controls,
                    format.sample_rate,
                    format.channels,
                )),
                problem: Box::new(|problem| eprintln!("stream problem: {problem:?}")),
            }
        }))?
    };
    println!("format: {format:?}");
    let (mut rendered, mut events) = receive.recv()?;

    // Stand in for the render thread: keep the rendered-audio buffer full.
    let channels = usize::from(format.channels);
    let step = 440.0 * std::f32::consts::TAU / format.sample_rate as f32;
    let mut frame = 0u64;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(2) {
        while rendered.slots() >= channels {
            let sample = if tone {
                (frame as f32 * step).sin()
            } else {
                0.0
            };
            for _ in 0..channels {
                let _ = rendered.push(sample);
            }
            frame += 1;
        }
        std::thread::sleep(Duration::from_millis(5));
    }

    let played = controls.frames_played();
    println!(
        "frames played in two seconds: {played} ({:.2} s at the device rate)",
        played as f64 / f64::from(format.sample_rate)
    );
    let mut reported = 0;
    while let Ok(event) = events.pop() {
        println!("event: {event:?}");
        reported += 1;
    }
    println!("events: {reported}");
    Ok(())
}
