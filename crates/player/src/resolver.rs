//! The Library as Playback Core sees it.

use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use softaux_library::database::writer::Report;
use softaux_library::database::{Opened, Unreadable};
use softaux_library::service::{EventSink, ExtensionSource, Library, LibraryEvent};
use softaux_library::sources::Extensions;
use softaux_playback_core::control::Message;
use softaux_playback_core::ports::{Expanded, LibraryPort, LibraryRemade, Resolved};
use softaux_playback_core::state::TrackRef;
use softaux_plugin_host::decoders::Decoders;

/// The extensions the enabled decoders list, read when a folder is walked,
/// so that installing or disabling a decoder changes what folders give.
pub fn extensions_of(decoders: Arc<RwLock<Decoders>>) -> ExtensionSource {
    Arc::new(move || {
        let decoders = decoders.read().unwrap_or_else(PoisonError::into_inner);
        Extensions::new(decoders.registry.supported_extensions().into_keys())
    })
}

/// Passes the Library's answers about playback to the control thread as
/// messages, and the others to the user interface.
pub fn to_control_and_interface(
    messages: Sender<Message>,
    interface: Sender<LibraryEvent>,
) -> EventSink {
    let messages = Mutex::new(messages);
    let interface = Mutex::new(interface);
    Arc::new(move |event| {
        let message = match event {
            LibraryEvent::Expanded {
                ticket,
                tracks,
                done,
            } => Message::Expanded(Expanded {
                ticket,
                tracks,
                done,
            }),
            LibraryEvent::Resolved { ticket, result } => Message::Resolved(Resolved {
                ticket,
                result: result.map_err(|unplayable| unplayable.to_string()),
            }),
            // The listener is told of a database that was damaged. One
            // left by another version of the player is what changing
            // versions does, and one that cannot be used at all is for the
            // library's own view to say.
            LibraryEvent::Database(Report::Opened(Opened::Remade {
                why: Unreadable::Damaged(reason),
                moved_to,
            })) => Message::LibraryRemade(LibraryRemade { moved_to, reason }),
            LibraryEvent::Database(_) => return,
            other @ (LibraryEvent::FolderListed { .. }
            | LibraryEvent::Playlists { .. }
            | LibraryEvent::PlaylistLoaded { .. }
            | LibraryEvent::PlaylistChanged { .. }
            | LibraryEvent::Metadata { .. }
            | LibraryEvent::CoverArt { .. }) => {
                let _ = interface
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .send(other);
                return;
            }
        };
        let _ = messages
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .send(message);
    })
}

/// Passes Playback Core's requests to the Library.
pub struct LibraryAdapter {
    library: Arc<Library>,
}

impl LibraryAdapter {
    pub fn new(library: Arc<Library>) -> Self {
        Self { library }
    }
}

impl LibraryPort for LibraryAdapter {
    fn resolve(&mut self, ticket: u64, track: &TrackRef) {
        self.library.resolve(ticket, track.clone());
    }

    fn expand(&mut self, ticket: u64, sources: &[PathBuf]) {
        self.library.expand(ticket, sources.to_vec());
    }

    fn cancel(&mut self, ticket: u64) {
        self.library.cancel(ticket);
    }

    // The Library has no scan yet: it comes with SOFT-83, and until then
    // the music folders are a setting that is kept and nothing more.
    fn set_music_folders(&mut self, _folders: &[PathBuf]) {}

    fn scan_music_folders(&mut self) {}
}
