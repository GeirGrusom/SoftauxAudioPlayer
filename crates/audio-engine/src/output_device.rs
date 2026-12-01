//! Opening and closing the output device.
//!
//! The device is opened when playback needs it and closed again a short while
//! after playback has stopped, so that the player does not hold the audio
//! device for as long as it is running.

use std::time::{Duration, Instant};

use softaux_platform::audio_device::{
    AudioHost, DeviceChoice, DeviceError, DeviceInfo, MakeCallback, OutputFormat, OutputStream,
};

/// How long after playback stops the device is closed.
pub const IDLE_CLOSE: Duration = Duration::from_secs(10);

/// The output device as the control thread sees it.
pub struct OutputDevice {
    host: Box<dyn AudioHost>,
    choice: DeviceChoice,
    stream: Option<Box<dyn OutputStream>>,
    /// When playback stopped, while it is stopped.
    stopped_at: Option<Instant>,
    idle_close: Duration,
}

impl OutputDevice {
    pub fn new(host: Box<dyn AudioHost>, choice: DeviceChoice, idle_close: Duration) -> Self {
        Self {
            host,
            choice,
            stream: None,
            stopped_at: None,
            idle_close,
        }
    }

    /// The format of the open stream, if one is open.
    pub fn format(&self) -> Option<OutputFormat> {
        self.stream.as_ref().map(|stream| stream.format())
    }

    /// Whether a stream is open.
    pub fn is_open(&self) -> bool {
        self.stream.is_some()
    }

    /// Opens the device for playback, closing any stream already open.
    /// `make_callback` builds the stream's callbacks for the device's format.
    pub fn open(&mut self, make_callback: MakeCallback) -> Result<OutputFormat, DeviceError> {
        self.stream = None;
        let stream = self.host.open_output(&self.choice, make_callback)?;
        let format = stream.format();
        self.stream = Some(stream);
        self.stopped_at = None;
        Ok(format)
    }

    /// The output devices there are to choose from.
    pub fn devices(&self) -> Result<Vec<DeviceInfo>, DeviceError> {
        self.host.output_devices()
    }

    /// Chooses another device. Takes effect the next time the device is
    /// opened.
    pub fn choose(&mut self, choice: DeviceChoice) {
        self.choice = choice;
    }

    /// Notes that playback is running, which keeps the device open.
    pub fn playback_started(&mut self) {
        self.stopped_at = None;
    }

    /// Notes that playback stopped at `now`.
    pub fn playback_stopped(&mut self, now: Instant) {
        self.stopped_at.get_or_insert(now);
    }

    /// Closes the device when playback has been stopped for the idle period.
    /// Called from time to time by the control thread.
    pub fn tick(&mut self, now: Instant) {
        let idle = self
            .stopped_at
            .is_some_and(|stopped| now.saturating_duration_since(stopped) >= self.idle_close);
        if idle {
            self.stream = None;
        }
    }

    pub fn close(&mut self) {
        self.stream = None;
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use softaux_platform::audio_device::SampleFormat;

    use super::*;

    const FORMAT: OutputFormat = OutputFormat {
        sample_rate: 44_100,
        channels: 2,
        sample_format: SampleFormat::F32,
    };

    /// A host whose streams count themselves while they are open.
    struct FakeHost {
        open_streams: Rc<Cell<u32>>,
        opened_choices: Rc<Cell<Option<DeviceChoice>>>,
    }

    struct FakeStream {
        open_streams: Rc<Cell<u32>>,
    }

    impl Drop for FakeStream {
        fn drop(&mut self) {
            self.open_streams.set(self.open_streams.get() - 1);
        }
    }

    impl OutputStream for FakeStream {
        fn format(&self) -> OutputFormat {
            FORMAT
        }
    }

    impl AudioHost for FakeHost {
        fn backend(&self) -> String {
            "fake".into()
        }

        fn output_devices(&self) -> Result<Vec<DeviceInfo>, DeviceError> {
            Ok(Vec::new())
        }

        fn open_output(
            &self,
            choice: &DeviceChoice,
            _make_callback: MakeCallback,
        ) -> Result<Box<dyn OutputStream>, DeviceError> {
            self.opened_choices.set(Some(choice.clone()));
            self.open_streams.set(self.open_streams.get() + 1);
            Ok(Box::new(FakeStream {
                open_streams: Rc::clone(&self.open_streams),
            }))
        }
    }

    struct Rig {
        device: OutputDevice,
        open_streams: Rc<Cell<u32>>,
        opened_choices: Rc<Cell<Option<DeviceChoice>>>,
    }

    fn rig() -> Rig {
        let open_streams = Rc::new(Cell::new(0));
        let opened_choices = Rc::new(Cell::new(None));
        let host = FakeHost {
            open_streams: Rc::clone(&open_streams),
            opened_choices: Rc::clone(&opened_choices),
        };
        Rig {
            device: OutputDevice::new(Box::new(host), DeviceChoice::Default, IDLE_CLOSE),
            open_streams,
            opened_choices,
        }
    }

    fn no_callback() -> MakeCallback {
        Box::new(|_| unreachable!("the fake host never asks for callbacks"))
    }

    // nornheim: SOFT-12/AC1
    #[test]
    fn open_returns_the_format_of_the_device() {
        let mut rig = rig();

        assert_eq!(rig.device.open(no_callback()), Ok(FORMAT));
    }

    // nornheim: SOFT-12
    #[test]
    fn opening_again_leaves_one_stream_open() {
        let mut rig = rig();
        rig.device.open(no_callback()).unwrap();

        rig.device.open(no_callback()).unwrap();

        assert_eq!(rig.open_streams.get(), 1);
    }

    // nornheim: SOFT-12/AC7
    #[test]
    fn device_is_closed_once_playback_has_been_stopped_for_the_idle_period() {
        let mut rig = rig();
        rig.device.open(no_callback()).unwrap();
        let stopped = Instant::now();
        rig.device.playback_stopped(stopped);

        rig.device.tick(stopped + IDLE_CLOSE);

        assert_eq!(rig.open_streams.get(), 0);
    }

    // nornheim: SOFT-12/AC7
    #[test]
    fn device_stays_open_while_playback_has_been_stopped_for_less_than_the_idle_period() {
        let mut rig = rig();
        rig.device.open(no_callback()).unwrap();
        let stopped = Instant::now();
        rig.device.playback_stopped(stopped);

        rig.device
            .tick(stopped + IDLE_CLOSE - Duration::from_secs(1));

        assert_eq!(rig.open_streams.get(), 1);
    }

    // nornheim: SOFT-12/AC7
    #[test]
    fn device_stays_open_when_playback_resumed_before_the_idle_period_ended() {
        let mut rig = rig();
        rig.device.open(no_callback()).unwrap();
        let stopped = Instant::now();
        rig.device.playback_stopped(stopped);
        rig.device.playback_started();

        rig.device.tick(stopped + IDLE_CLOSE * 2);

        assert_eq!(rig.open_streams.get(), 1);
    }

    // nornheim: SOFT-12/AC7
    #[test]
    fn idle_period_is_counted_from_the_first_time_playback_was_reported_stopped() {
        let mut rig = rig();
        rig.device.open(no_callback()).unwrap();
        let stopped = Instant::now();
        rig.device.playback_stopped(stopped);
        rig.device.playback_stopped(stopped + IDLE_CLOSE / 2);

        rig.device.tick(stopped + IDLE_CLOSE);

        assert_eq!(rig.open_streams.get(), 0);
    }

    // nornheim: SOFT-12
    #[test]
    fn format_of_a_closed_device_is_none() {
        let mut rig = rig();
        rig.device.open(no_callback()).unwrap();

        rig.device.close();

        assert_eq!(rig.device.format(), None);
    }

    // nornheim: SOFT-12/AC1
    #[test]
    fn device_chosen_is_the_one_asked_for_at_the_next_open() {
        let mut rig = rig();
        rig.device.choose(DeviceChoice::Id("headphones".into()));

        rig.device.open(no_callback()).unwrap();

        assert_eq!(
            rig.opened_choices.take(),
            Some(DeviceChoice::Id("headphones".into()))
        );
    }
}
