//! Buttons in the taskbar button's thumbnail preview.
//!
//! This is separate from SMTC: Windows shows the lock-screen session through
//! SMTC, but the toolbar below a taskbar thumbnail exists only when the app
//! adds it through `ITaskbarList3`. The toolbar and its window subclass belong
//! to the window's UI thread. [`Taskbar`] posts all work there.

use std::cell::{Cell, RefCell};
use std::sync::Arc;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Shell::{
    DefSubclassProc, ITaskbarList3, RemoveWindowSubclass, SetWindowSubclass, THB_FLAGS, THB_ICON,
    THB_TOOLTIP, THBF_DISABLED, THBF_ENABLED, THUMBBUTTON, TaskbarList,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, DestroyIcon, HICON, LR_DEFAULTCOLOR, LR_DEFAULTSIZE,
    RegisterWindowMessageW, WM_COMMAND,
};
use windows::core::{Error, w};

use super::Shared;
use crate::media_integration::{
    MediaCommand, MediaError, NowPlaying, PlaybackStatus, WindowCall, WindowDispatcher,
};

const SUBCLASS_ID: usize = 0x534f_4654_4153_4b31;
const THUMBNAIL_CLICKED: usize = 0x1800;
const PREVIOUS: u32 = 1;
const PLAY_PAUSE: u32 = 2;
const NEXT: u32 = 3;
const STOP: u32 = 4;

thread_local! {
    /// The actual toolbar stays on the thread that owns the HWND. Only the
    /// dispatcher handle travels to the media thread.
    static WINDOW_TASKBAR: RefCell<Option<Box<WindowTaskbar>>> = const { RefCell::new(None) };
}

/// A media-thread handle to the toolbar on the window thread.
pub(super) struct Taskbar {
    dispatch: WindowDispatcher,
}

impl Taskbar {
    /// Installs the toolbar on the calling window thread.
    pub(super) fn on_window(
        hwnd: HWND,
        shared: Arc<Shared>,
        dispatch: WindowDispatcher,
    ) -> Result<Self, MediaError> {
        let taskbar = WindowTaskbar::new(hwnd, shared)?;
        WINDOW_TASKBAR.with(|current| *current.borrow_mut() = Some(taskbar));
        Ok(Self { dispatch })
    }

    fn post(&self, call: WindowCall) {
        if let Err(error) = (self.dispatch)(call) {
            eprintln!("Windows taskbar media buttons could not be updated: {error}");
        }
    }

    /// Posts a transport-state change to the window thread. Position-only
    /// changes do not alter these buttons and are ignored by the receiver.
    pub(super) fn update(&self, now: &NowPlaying) {
        let now = now.clone();
        self.post(Box::new(move || {
            WINDOW_TASKBAR.with(|current| {
                if let Ok(current) = current.try_borrow()
                    && let Some(taskbar) = current.as_deref()
                {
                    taskbar.update(&now);
                }
            });
        }));
    }
}

impl Drop for Taskbar {
    fn drop(&mut self) {
        self.post(Box::new(|| {
            WINDOW_TASKBAR.with(|current| {
                if let Ok(mut current) = current.try_borrow_mut() {
                    current.take();
                }
            });
        }));
    }
}

/// Drops the toolbar on its window thread after the event loop returns.
pub(super) fn close_window_resources() {
    WINDOW_TASKBAR.with(|current| {
        if let Ok(mut current) = current.try_borrow_mut() {
            current.take();
        }
    });
}

struct WindowTaskbar {
    hwnd: HWND,
    taskbar: ITaskbarList3,
    shared: Arc<Shared>,
    button_created: u32,
    subclassed: Cell<bool>,
    added: Cell<bool>,
    current: RefCell<NowPlaying>,
    shown: RefCell<Option<NowPlaying>>,
    error: RefCell<Option<String>>,
}

impl WindowTaskbar {
    #[allow(
        unsafe_code,
        reason = "COM activation and HWND subclassing are OS boundaries"
    )]
    fn new(hwnd: HWND, shared: Arc<Shared>) -> Result<Box<Self>, MediaError> {
        // SAFETY: WinRT initialized COM on this UI thread before constructing
        // the media integration. The class and context are the documented
        // TaskbarList activation parameters.
        let taskbar: ITaskbarList3 =
            unsafe { CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER) }
                .map_err(|error| MediaError::Unavailable(error.to_string()))?;
        // SAFETY: this is the live TaskbarList object on the COM-initialized
        // window thread; HrInit takes no pointers or other preconditions.
        unsafe { taskbar.HrInit() }.map_err(|error| MediaError::Unavailable(error.to_string()))?;
        // SAFETY: the registered message name is a static, nul-terminated
        // wide string.
        let button_created = unsafe { RegisterWindowMessageW(w!("TaskbarButtonCreated")) };
        if button_created == 0 {
            return Err(MediaError::Unavailable(Error::from_thread().to_string()));
        }

        let this = Box::new(Self {
            hwnd,
            taskbar,
            shared,
            button_created,
            subclassed: Cell::new(false),
            added: Cell::new(false),
            current: RefCell::new(NowPlaying::default()),
            shown: RefCell::new(None),
            error: RefCell::new(None),
        });
        // SAFETY: this is the window's own UI thread and live top-level HWND.
        // `this` is boxed, so its address remains stable as reference data
        // until Drop removes this exact subclass on the same thread.
        let installed = unsafe {
            SetWindowSubclass(
                hwnd,
                Some(subclass),
                SUBCLASS_ID,
                std::ptr::from_ref(&*this) as usize,
            )
        };
        installed
            .ok()
            .map_err(|error| MediaError::Unavailable(error.to_string()))?;
        this.subclassed.set(true);
        this.restore();
        Ok(this)
    }

    fn update(&self, now: &NowPlaying) {
        *self.current.borrow_mut() = now.clone();
        let changed = self.shown.borrow().as_ref().is_none_or(|before| {
            before.status != now.status
                || before.can_play != now.can_play
                || before.can_go_next != now.can_go_next
                || before.can_go_previous != now.can_go_previous
        });
        if !changed {
            return;
        }
        match self.publish(now) {
            Ok(()) => {
                *self.shown.borrow_mut() = Some(now.clone());
                self.error.borrow_mut().take();
            }
            Err(error) => {
                let message = format!("{error} [HRESULT 0x{:08X}]", error.code().0 as u32);
                if self.error.borrow().as_ref() != Some(&message) {
                    eprintln!("Windows taskbar button publication failed: {message}");
                }
                *self.error.borrow_mut() = Some(message);
            }
        }
    }

    /// Explorer recreates thumbnail toolbars when it restarts. Forget the
    /// old publication and add the current buttons to the new taskbar.
    fn restore(&self) {
        self.added.set(false);
        *self.shown.borrow_mut() = None;
        let now = self.current.borrow().clone();
        self.update(&now);
    }

    #[allow(unsafe_code, reason = "Thumbnail toolbar calls are Win32 boundaries")]
    fn publish(&self, now: &NowPlaying) -> windows::core::Result<()> {
        let specifications = specifications(now);
        let mut buttons = Vec::with_capacity(specifications.len());
        // The taskbar copies each icon during the call. Keeping the owners in
        // this separate vector destroys our handles immediately afterwards,
        // including when building a later button fails.
        let mut icons = Vec::with_capacity(specifications.len());
        for specification in specifications {
            let (button, icon) = button(specification)?;
            buttons.push(button);
            icons.push(icon);
        }
        let result = if self.added.get() {
            // SAFETY: this is the live HWND on its UI thread. The button
            // slice and every icon it references remain alive for the call.
            unsafe { self.taskbar.ThumbBarUpdateButtons(self.hwnd, &buttons) }
        } else {
            // SAFETY: as above; the taskbar copies the button data and icons
            // before this call returns.
            unsafe { self.taskbar.ThumbBarAddButtons(self.hwnd, &buttons) }
                .map(|()| self.added.set(true))
        };
        drop(buttons);
        drop(icons);
        result
    }

    fn message(&self, message: u32, wparam: WPARAM) -> bool {
        if message == self.button_created {
            self.restore();
            return true;
        }
        if message == WM_COMMAND && ((wparam.0 >> 16) & 0xffff) == THUMBNAIL_CLICKED {
            let id = (wparam.0 & 0xffff) as u32;
            if let Some(command) = command_for_button(id) {
                self.shared.send(command);
                return true;
            }
        }
        false
    }
}

impl Drop for WindowTaskbar {
    #[allow(unsafe_code, reason = "Removing an HWND subclass is an OS boundary")]
    fn drop(&mut self) {
        if self.subclassed.get() {
            // SAFETY: construction and this removal are both on the window's
            // UI thread, with the same callback and subclass ID. The boxed
            // reference data remains alive until this removal finishes.
            unsafe {
                let _ = RemoveWindowSubclass(self.hwnd, Some(subclass), SUBCLASS_ID);
            }
            self.subclassed.set(false);
        }
    }
}

#[allow(
    unsafe_code,
    reason = "The window-subclass callback is a Win32 boundary"
)]
unsafe extern "system" fn subclass(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _subclass_id: usize,
    reference: usize,
) -> LRESULT {
    // SAFETY: reference is the stable Box<WindowTaskbar> address installed by
    // WindowTaskbar::new. RemoveWindowSubclass on the same UI thread prevents
    // any later callback before that box is released.
    let taskbar = unsafe { &*(reference as *const WindowTaskbar) };
    let handled = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        taskbar.message(message, wparam)
    }));
    match handled {
        Ok(true) => LRESULT(0),
        Ok(false) => {
            // SAFETY: unhandled messages are forwarded unchanged to the next
            // window procedure in the subclass chain.
            unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
        }
        Err(_) => {
            eprintln!("a Windows taskbar button callback panicked");
            // SAFETY: as above, forward the original message after containing
            // the panic so it never unwinds through the Win32 caller.
            unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IconKind {
    Play,
    Pause,
    Previous,
    Next,
    Stop,
}

impl IconKind {
    fn png(self) -> &'static [u8] {
        match self {
            Self::Play => &include_bytes!("icons/player-play.png")[..],
            Self::Pause => &include_bytes!("icons/player-pause.png")[..],
            Self::Previous => &include_bytes!("icons/player-skip-back.png")[..],
            Self::Next => &include_bytes!("icons/player-skip-forward.png")[..],
            Self::Stop => &include_bytes!("icons/player-stop.png")[..],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Specification {
    id: u32,
    icon: IconKind,
    tooltip: &'static str,
    enabled: bool,
}

fn specifications(now: &NowPlaying) -> [Specification; 4] {
    let playing = now.status == PlaybackStatus::Playing;
    [
        Specification {
            id: PREVIOUS,
            icon: IconKind::Previous,
            tooltip: "Previous",
            enabled: now.can_go_previous,
        },
        Specification {
            id: PLAY_PAUSE,
            icon: if playing {
                IconKind::Pause
            } else {
                IconKind::Play
            },
            tooltip: if playing { "Pause" } else { "Play" },
            enabled: now.can_play,
        },
        Specification {
            id: NEXT,
            icon: IconKind::Next,
            tooltip: "Next",
            enabled: now.can_go_next,
        },
        Specification {
            id: STOP,
            icon: IconKind::Stop,
            tooltip: "Stop",
            enabled: now.can_play,
        },
    ]
}

fn command_for_button(id: u32) -> Option<MediaCommand> {
    match id {
        PREVIOUS => Some(MediaCommand::Previous),
        PLAY_PAUSE => Some(MediaCommand::PlayPause),
        NEXT => Some(MediaCommand::Next),
        STOP => Some(MediaCommand::Stop),
        _ => None,
    }
}

fn tooltip(text: &str) -> [u16; 260] {
    let mut result = [0; 260];
    for (target, source) in result.iter_mut().zip(text.encode_utf16().take(259)) {
        *target = source;
    }
    result
}

fn button(specification: Specification) -> windows::core::Result<(THUMBBUTTON, Icon)> {
    let icon = Icon::new(specification.icon)?;
    // iId is always required; the mask says which other fields to read.
    let button = THUMBBUTTON {
        dwMask: THB_ICON | THB_TOOLTIP | THB_FLAGS,
        iId: specification.id,
        hIcon: icon.0,
        szTip: tooltip(specification.tooltip),
        dwFlags: if specification.enabled {
            THBF_ENABLED
        } else {
            THBF_DISABLED
        },
        ..Default::default()
    };
    Ok((button, icon))
}

struct Icon(HICON);

impl Icon {
    #[allow(
        unsafe_code,
        reason = "Creating and destroying HICONs is a Win32 boundary"
    )]
    fn new(kind: IconKind) -> windows::core::Result<Self> {
        let bytes = kind.png();
        // CreateIconFromResourceEx requires DWORD-aligned resource bits. Copy
        // through u32 words rather than assuming the alignment of a byte
        // slice, and exclude the final padding from the slice passed below.
        let mut words = Vec::<u32>::with_capacity(bytes.len().div_ceil(4));
        for chunk in bytes.chunks(4) {
            let mut word = [0; 4];
            word[..chunk.len()].copy_from_slice(chunk);
            words.push(u32::from_ne_bytes(word));
        }
        // SAFETY: `words` contains a copy of `bytes` and outlives the call.
        // The slice excludes padding, is DWORD-aligned, and the version and
        // flags are the documented values for a PNG-backed icon resource.
        let icon = unsafe {
            let aligned = std::slice::from_raw_parts(words.as_ptr().cast::<u8>(), bytes.len());
            CreateIconFromResourceEx(
                aligned,
                true,
                0x0003_0000,
                0,
                0,
                LR_DEFAULTCOLOR | LR_DEFAULTSIZE,
            )
        }?;
        Ok(Self(icon))
    }
}

impl Drop for Icon {
    #[allow(unsafe_code, reason = "Destroying an owned HICON is a Win32 boundary")]
    fn drop(&mut self) {
        // SAFETY: this object owns the handle returned by
        // CreateIconFromResourceEx and destroys it exactly once. The taskbar
        // made its own copy during ThumbBarAddButtons/ThumbBarUpdateButtons.
        unsafe {
            let _ = DestroyIcon(self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // nornheim: SOFT-153
    #[test]
    fn thumbnail_buttons_become_the_player_transport_commands() {
        assert_eq!(command_for_button(PREVIOUS), Some(MediaCommand::Previous));
        assert_eq!(
            command_for_button(PLAY_PAUSE),
            Some(MediaCommand::PlayPause)
        );
        assert_eq!(command_for_button(NEXT), Some(MediaCommand::Next));
        assert_eq!(command_for_button(STOP), Some(MediaCommand::Stop));
        assert_eq!(command_for_button(99), None);
    }

    // nornheim: SOFT-153
    #[test]
    fn play_pause_follows_the_playback_state() {
        let mut now = NowPlaying {
            can_play: true,
            can_go_next: true,
            can_go_previous: true,
            ..NowPlaying::default()
        };
        let paused = specifications(&now);
        assert_eq!(paused[1].icon, IconKind::Play);
        assert_eq!(paused[1].tooltip, "Play");

        now.status = PlaybackStatus::Playing;
        let playing = specifications(&now);
        assert_eq!(playing[1].icon, IconKind::Pause);
        assert_eq!(playing[1].tooltip, "Pause");
        assert!(playing.iter().all(|button| button.enabled));
    }

    // nornheim: SOFT-153
    #[test]
    fn unavailable_transport_actions_are_disabled() {
        let buttons = specifications(&NowPlaying::default());
        assert!(buttons.iter().all(|button| !button.enabled));
    }

    // nornheim: SOFT-153
    #[test]
    fn tooltips_are_nul_terminated_utf16() {
        let tip = tooltip("Play");
        assert_eq!(&tip[..5], &[80, 108, 97, 121, 0]);
        assert!(tip[5..].iter().all(|unit| *unit == 0));
    }

    // nornheim: SOFT-153
    #[test]
    fn a_long_tooltip_keeps_its_last_unit_nul() {
        let tip = tooltip(&"x".repeat(300));
        assert_eq!(tip[258], b'x' as u16);
        assert_eq!(tip[259], 0);
    }

    // nornheim: SOFT-153
    #[test]
    fn every_embedded_icon_is_a_png() {
        for kind in [
            IconKind::Play,
            IconKind::Pause,
            IconKind::Previous,
            IconKind::Next,
            IconKind::Stop,
        ] {
            assert!(kind.png().starts_with(b"\x89PNG\r\n\x1a\n"));
        }
    }

    // nornheim: SOFT-153
    #[test]
    fn every_embedded_icon_becomes_an_hicon() {
        for kind in [
            IconKind::Play,
            IconKind::Pause,
            IconKind::Previous,
            IconKind::Next,
            IconKind::Stop,
        ] {
            Icon::new(kind).unwrap();
        }
    }
}
