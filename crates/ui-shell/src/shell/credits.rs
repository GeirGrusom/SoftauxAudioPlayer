//! The credits window: the player's own licence, the works it contains by
//! licence, and the plugins.

use std::rc::Rc;

use slint::{ComponentHandle, ModelRc, VecModel};
use softaux_playback_core::state::State;

use super::Inner;
use crate::credits::{LICENCES, WORKS, Work};
use crate::panel::plain;
use crate::ui;

/// The longest title or detail of a row, in characters.
const LINE_CHARS: usize = 200;

/// Where the player's source is.
const SOURCE: &str = env!("CARGO_PKG_REPOSITORY");

fn row(kind: ui::CreditKind, title: &str, detail: &str, licence: usize) -> ui::CreditRow {
    ui::CreditRow {
        kind,
        title: plain(title, LINE_CHARS).into(),
        detail: plain(detail, LINE_CHARS).into(),
        licence: i32::try_from(licence).unwrap_or(i32::MAX),
    }
}

/// A work's name with its version, and beside it its notice, or else those
/// it names as its authors.
fn work_row(work: &Work) -> ui::CreditRow {
    let title = format!("{} {}", work.name, work.version);
    let detail = if work.notice.is_empty() {
        work.authors.join(", ")
    } else {
        work.notice.to_owned()
    };
    row(ui::CreditKind::Work, title.trim(), &detail, 0)
}

/// A work a plugin contains: its name with its version, and beside it its
/// licence and those it names as its authors.
fn plugin_work_row(work: &softaux_playback_core::state::Work) -> ui::CreditRow {
    let title = format!("{} {}", work.name, work.version);
    let detail = if work.authors.is_empty() {
        work.licence.clone()
    } else {
        format!("{} · {}", work.licence, work.authors.join(", "))
    };
    row(ui::CreditKind::Work, title.trim(), &detail, 0)
}

/// The rows of the credits: the player, each licence with the works under
/// it, and each plugin with its own licence and the works it contains.
pub(crate) fn rows(state: &State) -> Vec<ui::CreditRow> {
    let mut rows = vec![row(
        ui::CreditKind::Player,
        &format!("Softaux Audio Player {}", env!("CARGO_PKG_VERSION")),
        &format!("{} · {SOURCE}", env!("CARGO_PKG_LICENSE")),
        0,
    )];
    for (place, licence) in LICENCES.iter().enumerate() {
        rows.push(row(ui::CreditKind::Licence, licence.id, "", place));
        rows.extend(licence.works.iter().map(|work| work_row(&WORKS[*work])));
    }
    if !state.plugins.installed.is_empty() {
        rows.push(row(ui::CreditKind::Plugins, "Plugins", "", 0));
    }
    for plugin in &state.plugins.installed {
        // Its own licence, by the first line of the text in its package.
        let licence = plugin
            .license
            .as_deref()
            .and_then(|text| text.lines().find(|line| !line.trim().is_empty()))
            .map(str::trim)
            .unwrap_or_default();
        rows.push(row(
            ui::CreditKind::Plugin,
            &format!("{} {}", plugin.name, plugin.version),
            licence,
            0,
        ));
        rows.extend(plugin.works.iter().map(plugin_work_row));
    }
    rows
}

impl Inner {
    /// Opens the credits window, or shows it again with what is installed
    /// now.
    pub(super) fn show_credits(self: &Rc<Self>) {
        let Some(main) = self.window() else { return };
        let existing = self
            .credits
            .borrow()
            .as_ref()
            .map(ComponentHandle::clone_strong);
        let window = match existing {
            Some(window) => window,
            None => {
                let Ok(window) = ui::CreditsWindow::new() else {
                    return;
                };
                self.connect_credits(&window);
                *self.credits.borrow_mut() = Some(window.clone_strong());
                window
            }
        };
        // A window has tokens of its own: the colours and the motion of
        // the main window are handed on.
        let tokens = window.global::<ui::Tokens>();
        tokens.set_ice(main.global::<ui::Tokens>().get_ice());
        tokens.set_still(main.global::<ui::Tokens>().get_still());
        let view = window.global::<ui::CreditsView>();
        view.set_rows(ModelRc::new(VecModel::from(rows(&self.state.borrow()))));
        view.set_text_title("".into());
        view.set_text("".into());
        let _ = window.show();
    }

    fn connect_credits(self: &Rc<Self>, window: &ui::CreditsWindow) {
        let view = window.global::<ui::CreditsView>();
        view.on_open_text({
            let window = window.as_weak();
            move |licence| {
                let Some(window) = window.upgrade() else {
                    return;
                };
                let Some(licence) = usize::try_from(licence)
                    .ok()
                    .and_then(|place| LICENCES.get(place))
                else {
                    return;
                };
                let view = window.global::<ui::CreditsView>();
                view.set_text_scroll(0.0);
                view.set_text(licence.text.into());
                view.set_text_title(licence.id.into());
            }
        });
        view.on_close_text({
            let window = window.as_weak();
            move || {
                if let Some(window) = window.upgrade() {
                    window.global::<ui::CreditsView>().set_text_title("".into());
                }
            }
        });
        view.on_close({
            let window = window.as_weak();
            move || {
                if let Some(window) = window.upgrade() {
                    let _ = window.hide();
                }
            }
        });
    }
}
