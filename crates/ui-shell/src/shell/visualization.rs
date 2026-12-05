//! The visualization view: putting the Visualization Host's frames on
//! screen, and telling the host where and whether they are shown.

use std::rc::Rc;
use std::time::Duration;

use slint::{ComponentHandle, Image, SharedString, Timer};
use softaux_playback_core::core::{Command, PluginCommand, Target};
use softaux_playback_core::state::{PluginInfo, PluginKind};
use softaux_visualization_host::target::{Frame, SurfaceSize};

use super::Inner;
use crate::panel::{NAME_CHARS, plain};
use crate::ui;

/// How long the area has to keep its size before the host is told of it.
/// A window being dragged to another size is reported once, when it
/// settles.
pub const SETTLE: Duration = Duration::from_millis(150);

/// What the shell asks of the Visualization Host.
pub trait VisualizationPort {
    /// The area frames are shown in, or that there is none.
    fn surface(&self, surface: Option<SurfaceSize>);
    /// Whether the area is shown: not hidden or minimized.
    fn visible(&self, visible: bool);
    /// Hands back the texture of a frame that has been replaced.
    fn give_back(&self, texture: wgpu::Texture);
}

/// For where there is no Visualization Host.
pub struct NoVisualization;

impl VisualizationPort for NoVisualization {
    fn surface(&self, _surface: Option<SurfaceSize>) {}
    fn visible(&self, _visible: bool) {}
    fn give_back(&self, _texture: wgpu::Texture) {}
}

/// Where a frame goes so that it covers whole pixels of the display.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    /// Where the image goes inside the area, in the window's own units.
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    /// The size of the frame: the device pixels the image covers.
    pub pixels: (u32, u32),
}

/// Works out where a frame goes in an area. The area is given by where it
/// is in the window and its size, in the window's own units, of which
/// `scale` device pixels make one.
///
/// At a scale that is not a whole number the edges of the area fall inside
/// device pixels. The image is put on the whole pixels within the area, and
/// the frame is made that many pixels, so that each texel is one pixel and
/// nothing is resampled.
pub fn placement(position: (f32, f32), size: (f32, f32), scale: f32) -> Placement {
    let scale = if scale > 0.0 { scale } else { 1.0 };
    // A small allowance, so that an edge that is on a pixel boundary but
    // for rounding stays there.
    let inside = |from: f32, length: f32| {
        let first = (from * scale - 0.001).ceil();
        let end = ((from + length) * scale + 0.001).floor();
        (first, (end - first).max(1.0))
    };
    let (left, columns) = inside(position.0, size.0);
    let (top, rows) = inside(position.1, size.1);
    Placement {
        x: left / scale - position.0,
        y: top / scale - position.1,
        width: columns / scale,
        height: rows / scale,
        pixels: (columns as u32, rows as u32),
    }
}

/// What the view keeps between calls.
#[derive(Default)]
pub(super) struct Visualization {
    /// The area as last told by the view: position and size.
    pub area: Option<((f32, f32), (f32, f32))>,
    /// What the host was last told.
    pub reported: Option<SurfaceSize>,
    pub visible: bool,
    /// The texture on screen, to hand back when the next frame replaces it.
    pub shown: Option<wgpu::Texture>,
    /// The window the visualization is in when it is not in its pane.
    pub window: Option<ui::VisualizationWindow>,
    pub full_screen: bool,
}

impl Inner {
    /// The visualizers installed.
    fn visualizers(&self) -> Vec<PluginInfo> {
        self.state
            .borrow()
            .plugins
            .installed
            .iter()
            .filter(|plugin| plugin.kind == PluginKind::Visualizer)
            .cloned()
            .collect()
    }

    /// Does `set` with the view the visualization is shown in: its own
    /// window's, or the main window's.
    fn with_view(&self, set: impl Fn(ui::VisualizationView<'_>)) {
        if let Some(window) = &self.visualization.borrow().window {
            set(window.global::<ui::VisualizationView>());
        }
        if let Some(window) = self.window() {
            set(window.global::<ui::VisualizationView>());
        }
    }

    /// The scale of the window the visualization is shown in.
    fn visualization_scale(&self) -> f32 {
        match &self.visualization.borrow().window {
            Some(window) => window.window().scale_factor(),
            None => self
                .window()
                .map_or(1.0, |window| window.window().scale_factor()),
        }
    }

    /// Shows which visualizers there are and which one draws.
    pub(super) fn show_visualizers(&self) {
        let visualizers = self.visualizers();
        let selected = self.state.borrow().visualizer.selected.clone();
        let selected_none = selected.is_none();
        // The first choice in the list is to have none.
        let none = self.window().map_or_else(SharedString::new, |window| {
            window.global::<ui::VisualizationView>().get_none()
        });
        let names: Vec<SharedString> = std::iter::once(none)
            .chain(
                visualizers
                    .iter()
                    .map(|plugin| SharedString::from(plain(&plugin.name, NAME_CHARS))),
            )
            .collect();
        self.visualizer_names.set_vec(names);
        let index = selected
            .and_then(|id| visualizers.iter().position(|plugin| plugin.id == id))
            .and_then(|index| i32::try_from(index).ok())
            .unwrap_or(-1);
        self.with_view(|view| view.set_selected(index));
        // With no visualizer to draw, the last frame of the one that drew is
        // taken down, and its texture goes back to the host.
        if selected_none {
            self.clear_frame();
        }
    }

    /// Takes the frame on screen down. Its texture goes back to the host.
    fn clear_frame(&self) {
        if let Some(texture) = self.visualization.borrow_mut().shown.take() {
            self.visualizations.give_back(texture);
        }
        self.with_view(|view| view.set_has_frame(false));
    }

    /// Tells the host whether the visualization is shown, when that has
    /// changed: its pane is open or it has its own window, and the window
    /// it is in is not minimized.
    pub(super) fn update_visualization_visibility(&self) {
        let Some(window) = self.window() else { return };
        let pane_open = window.global::<ui::Shell>().get_pane() == "visualization";
        let visible = {
            let visualization = self.visualization.borrow();
            match &visualization.window {
                Some(own) => !own.window().is_minimized(),
                None => pane_open && !window.window().is_minimized(),
            }
        };
        let changed =
            std::mem::replace(&mut self.visualization.borrow_mut().visible, visible) != visible;
        if changed {
            self.visualizations.visible(visible);
            self.send(Command::Plugin(PluginCommand::ShowVisualizer(visible)));
        }
    }

    /// The area has settled: the frame's place is worked out and the host
    /// is told the size, if it is another than it was told before.
    pub(super) fn area_settled(&self) {
        let Some((position, size)) = self.visualization.borrow().area else {
            return;
        };
        let scale = self.visualization_scale();
        let placed = placement(position, size, scale);
        self.with_view(|view| {
            view.set_image_x(placed.x);
            view.set_image_y(placed.y);
            view.set_image_width(placed.width);
            view.set_image_height(placed.height);
        });
        let surface = SurfaceSize {
            width: placed.pixels.0,
            height: placed.pixels.1,
            scale,
        };
        let changed = self.visualization.borrow_mut().reported.replace(surface) != Some(surface);
        if changed {
            self.visualizations.surface(Some(surface));
        }
    }

    /// Takes a finished frame: it is shown in place of the one before,
    /// whose texture goes back to the host.
    pub(super) fn show_frame(&self, frame: Frame) {
        // A frame of another size than the area now has is from before a
        // resize: it goes straight back.
        // So does one that was on its way when the listener chose to have
        // no visualizer.
        let wanted = self.visualization.borrow().reported;
        let fits = self.state.borrow().visualizer.selected.is_some()
            && wanted.is_some_and(|surface| {
                (surface.width, surface.height) == (frame.width, frame.height)
            });
        let image = fits
            .then(|| Image::try_from(frame.texture.clone()).ok())
            .flatten();
        let Some(image) = image else {
            self.visualizations.give_back(frame.texture);
            return;
        };
        self.with_view(|view| {
            view.set_frame(image.clone());
            view.set_has_frame(true);
        });
        let replaced = self.visualization.borrow_mut().shown.replace(frame.texture);
        if let Some(replaced) = replaced {
            self.visualizations.give_back(replaced);
        }
    }

    fn connect_visualization_view(self: &Rc<Self>, view: ui::VisualizationView<'_>) {
        view.set_visualizers(slint::ModelRc::from(Rc::clone(&self.visualizer_names)));
        view.on_select({
            let inner = Rc::clone(self);
            move |index| {
                let chosen = usize::try_from(index).ok().and_then(|index| {
                    inner
                        .visualizers()
                        .get(index)
                        .map(|plugin| plugin.id.clone())
                });
                inner.send(Command::Plugin(PluginCommand::SelectVisualizer(
                    chosen.clone(),
                )));
                inner.set_panel_target(chosen.map(Target::Visualizer));
            }
        });
        view.on_area({
            let inner = Rc::clone(self);
            move |x, y, width, height| {
                inner.visualization.borrow_mut().area = Some(((x, y), (width, height)));
                // Told when it has kept its size for a moment.
                let settled = Rc::clone(&inner);
                inner
                    .settle
                    .start(slint::TimerMode::SingleShot, SETTLE, move || {
                        settled.area_settled();
                    });
            }
        });
        view.on_detach({
            let inner = Rc::clone(self);
            move || {
                let in_pane = inner.visualization.borrow().window.is_none();
                inner.set_detached(in_pane);
            }
        });
        view.on_toggle_full_screen({
            let inner = Rc::clone(self);
            move || {
                let mut visualization = inner.visualization.borrow_mut();
                visualization.full_screen = !visualization.full_screen;
                if let Some(window) = &visualization.window {
                    window.window().set_fullscreen(visualization.full_screen);
                }
            }
        });
    }

    /// Moves the visualization into a window of its own, or back into its
    /// pane.
    pub(super) fn set_detached(self: &Rc<Self>, detached: bool) {
        let Some(main) = self.window() else { return };
        if detached {
            let Ok(window) = ui::VisualizationWindow::new() else {
                return;
            };
            super::keep_submissions_clear_of(window.window());
            self.connect_visualization_view(window.global::<ui::VisualizationView>());
            window.window().on_close_requested({
                let inner = Rc::clone(self);
                move || {
                    // Back into the pane, once this callback has returned.
                    let inner = Rc::clone(&inner);
                    Timer::single_shot(Duration::ZERO, move || inner.set_detached(false));
                    slint::CloseRequestResponse::HideWindow
                }
            });
            let _ = window.show();
            self.visualization.borrow_mut().window = Some(window);
        } else {
            let closed = {
                let mut visualization = self.visualization.borrow_mut();
                visualization.full_screen = false;
                visualization.window.take()
            };
            if let Some(window) = closed {
                let _ = window.hide();
            }
        }
        // The frame on screen was for the other area.
        self.clear_frame();
        main.global::<ui::VisualizationView>()
            .set_detached(detached);
        self.show_visualizers();
        self.update_visualization_visibility();
    }

    pub(super) fn connect_visualization(self: &Rc<Self>, window: &ui::AppWindow) {
        self.connect_visualization_view(window.global::<ui::VisualizationView>());
    }

    /// The panel is for the plugin of the pane that is open: the slot
    /// picked in the effects, or the visualizer that draws.
    pub(super) fn pane_changed(&self, pane: &str) {
        let Some(window) = self.window() else { return };
        match pane {
            "visualization" => {
                let selected = self.state.borrow().visualizer.selected.clone();
                self.set_panel_target(selected.map(Target::Visualizer));
            }
            "chain" => {
                let picked = window.global::<ui::ChainView>().get_selected();
                let slot = usize::try_from(picked)
                    .ok()
                    .and_then(|index| self.state.borrow().chain.get(index).map(|slot| slot.id));
                self.set_panel_target(slot.map(Target::Slot));
            }
            // The devices there are may have changed since they were last
            // looked for.
            "settings" => self.send(Command::ListDevices),
            // A decoder's settings are shown when asked for.
            "plugins" => self.set_panel_target(None),
            "library" => self.library_opened(),
            _ => {}
        }
        self.update_visualization_visibility();
    }
}
