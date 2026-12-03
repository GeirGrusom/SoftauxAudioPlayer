//! The effects view and the parameter panel.

use std::rc::Rc;

use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use softaux_playback_core::core::{Command, PluginCommand, Target};
use softaux_playback_core::state::{
    ParamValue, ParamValues, PluginInfo, PluginKind, Preset, SlotId, SlotStatus,
};

use super::Inner;
use crate::panel::{
    self, Control, ControlKind, NAME_CHARS, default_of, plain, value_from_slider, value_from_text,
};
use crate::ui;

/// A share of real time as a listener reads it.
fn percent(share: f32) -> String {
    format!("{}%", (share * 100.0).round())
}

fn row(index: i32) -> Option<usize> {
    usize::try_from(index).ok()
}

impl Inner {
    fn plugin_command(&self, command: PluginCommand) {
        self.send(Command::Plugin(command));
    }

    fn slot_at(&self, index: i32) -> Option<SlotId> {
        self.state
            .borrow()
            .chain
            .get(row(index)?)
            .map(|slot| slot.id)
    }

    /// The effects that can be added: the DSP plugins installed.
    fn effects(&self) -> Vec<PluginInfo> {
        self.state
            .borrow()
            .plugins
            .installed
            .iter()
            .filter(|plugin| plugin.kind == PluginKind::Dsp)
            .cloned()
            .collect()
    }

    /// Shows the chain: its slots in order, each with what it is doing.
    pub(super) fn show_chain(&self) {
        let Some(window) = self.window() else { return };
        let view = window.global::<ui::ChainView>();
        let state = self.state.borrow();
        let rows: Vec<ui::SlotRow> = state
            .chain
            .iter()
            .map(|slot| {
                let name = state
                    .plugins
                    .get(&slot.plugin)
                    .map_or(slot.plugin.as_str(), |plugin| plugin.name.as_str());
                let (status, reason) = match &slot.status {
                    SlotStatus::Preparing => (ui::SlotState::Preparing, ""),
                    SlotStatus::Active => (ui::SlotState::Active, ""),
                    SlotStatus::Bypassed => (ui::SlotState::Bypassed, ""),
                    SlotStatus::SwitchedOff(reason) => {
                        (ui::SlotState::SwitchedOff, reason.as_str())
                    }
                    SlotStatus::Missing => (ui::SlotState::Missing, ""),
                };
                ui::SlotRow {
                    name: plain(name, NAME_CHARS).into(),
                    state: status,
                    reason: plain(reason, 200).into(),
                    bypassed: slot.bypassed,
                    load: state
                        .chain_load
                        .slowest
                        .filter(|(slowest, _)| *slowest == slot.id)
                        .map(|(_, share)| percent(share))
                        .unwrap_or_default()
                        .into(),
                }
            })
            .collect();
        let has_slots = !rows.is_empty();
        self.slot_rows.set_vec(rows);
        let load = if has_slots {
            percent(state.chain_load.total)
        } else {
            String::new()
        };
        view.set_load(load.into());
        // A slot that is gone is no longer picked.
        if row(view.get_selected()).is_some_and(|picked| picked >= state.chain.len()) {
            view.set_selected(-1);
        }
        drop(state);
        let names: Vec<SharedString> = self
            .effects()
            .iter()
            .map(|plugin| SharedString::from(plain(&plugin.name, NAME_CHARS)))
            .collect();
        // What is offered changes when a plugin is installed or removed. The
        // box is then given a list of its own and shows the first effect
        // offered: the place it showed may be another effect's now, or none.
        if view.get_available().iter().ne(names.iter().cloned()) {
            view.set_available(ModelRc::from(Rc::new(VecModel::from(names))));
            view.set_choice(0);
        }
    }

    /// The plugin the panel is for, with the values its parameters have.
    fn panel_subject(&self) -> Option<(PluginInfo, ParamValues)> {
        let state = self.state.borrow();
        match self.panel_target.borrow().as_ref()? {
            Target::Slot(slot) => {
                let slot = state.chain.iter().find(|candidate| candidate.id == *slot)?;
                Some((
                    state.plugins.get(&slot.plugin)?.clone(),
                    slot.params.clone(),
                ))
            }
            Target::Visualizer(id) => Some((
                state.plugins.get(id)?.clone(),
                state
                    .visualizer
                    .settings
                    .iter()
                    .find(|settings| settings.plugin == *id)
                    .map(|settings| settings.params.clone())
                    .unwrap_or_default(),
            )),
            Target::Decoder(id) => Some((
                state.plugins.get(id)?.clone(),
                state
                    .decoders
                    .iter()
                    .find(|decoder| decoder.plugin == *id)
                    .map(|decoder| decoder.params.clone())
                    .unwrap_or_default(),
            )),
        }
    }

    /// The presets the panel offers: the listener's own, then those that
    /// came with the plugin and that none of the listener's has the name of.
    fn panel_presets(&self, plugin: &PluginInfo) -> Vec<(Preset, bool)> {
        let state = self.state.borrow();
        let own: Vec<Preset> = state
            .presets
            .iter()
            .find(|presets| presets.plugin == plugin.id)
            .map(|presets| presets.presets.clone())
            .unwrap_or_default();
        let shipped = plugin
            .presets
            .iter()
            .filter(|preset| !own.iter().any(|mine| mine.name == preset.name))
            .cloned()
            .map(|preset| (preset, true));
        own.iter()
            .cloned()
            .map(|preset| (preset, false))
            .chain(shipped)
            .collect()
    }

    /// Shows the panel for the plugin it is set to, built from the
    /// plugin's manifest and the values reported for it.
    pub(super) fn show_panel(&self) {
        let Some(window) = self.window() else { return };
        let view = window.global::<ui::Panel>();
        let Some((plugin, values)) = self.panel_subject() else {
            view.set_title("".into());
            self.control_rows.set_vec(Vec::new());
            self.preset_rows.set_vec(Vec::new());
            return;
        };
        view.set_title(plain(&plugin.name, NAME_CHARS).into());
        view.set_applies_later(matches!(
            *self.panel_target.borrow(),
            Some(Target::Decoder(_))
        ));
        let rows: Vec<ui::ControlRow> = panel::controls(&plugin.params, &values)
            .into_iter()
            .map(|control: Control| {
                let (kind, choices) = match control.kind {
                    ControlKind::Heading => (ui::ControlType::Heading, Vec::new()),
                    ControlKind::Number => (ui::ControlType::Number, Vec::new()),
                    ControlKind::Toggle => (ui::ControlType::Toggle, Vec::new()),
                    ControlKind::Choice(choices) => (ui::ControlType::Choice, choices),
                };
                ui::ControlRow {
                    r#type: kind,
                    param: control
                        .param
                        .and_then(|param| i32::try_from(param).ok())
                        .unwrap_or(-1),
                    name: control.name.into(),
                    unit: control.unit.into(),
                    position: control.position,
                    position_step: control.position_step,
                    text: control.text.into(),
                    index: control.index,
                    choices: ModelRc::from(Rc::new(VecModel::from(
                        choices
                            .into_iter()
                            .map(SharedString::from)
                            .collect::<Vec<_>>(),
                    ))),
                    is_default: control.is_default,
                }
            })
            .collect();
        // Rows are changed in place where the panel is for the same
        // parameters as before, so that a control being dragged stays the
        // control it was.
        if self.control_rows.row_count() == rows.len() {
            for (index, row) in rows.into_iter().enumerate() {
                if self.control_rows.row_data(index).as_ref() != Some(&row) {
                    self.control_rows.set_row_data(index, row);
                }
            }
        } else {
            self.control_rows.set_vec(rows);
        }
        self.preset_rows.set_vec(
            self.panel_presets(&plugin)
                .into_iter()
                .map(|(preset, shipped)| ui::PresetRow {
                    name: plain(&preset.name, NAME_CHARS).into(),
                    shipped,
                })
                .collect::<Vec<_>>(),
        );
    }

    /// Sets which plugin the panel is for.
    pub(super) fn set_panel_target(&self, target: Option<Target>) {
        *self.panel_target.borrow_mut() = target;
        self.show_panel();
    }

    /// Sends a new value for one of the parameters of the panel's plugin.
    fn set_panel_param(
        &self,
        param: i32,
        value: impl FnOnce(&softaux_playback_core::state::Param) -> Option<ParamValue>,
    ) {
        let Some(target) = self.panel_target.borrow().clone() else {
            return;
        };
        let Some((plugin, _)) = self.panel_subject() else {
            return;
        };
        let Some(param) = row(param).and_then(|index| plugin.params.get(index)) else {
            return;
        };
        if let Some(value) = value(param) {
            self.plugin_command(PluginCommand::SetParam {
                target,
                param: param.id.clone(),
                value,
            });
        }
    }

    pub(super) fn connect_chain(self: &Rc<Self>, window: &ui::AppWindow) {
        let view = window.global::<ui::ChainView>();
        view.on_add({
            let inner = Rc::clone(self);
            move |index| {
                if let Some(plugin) =
                    row(index).and_then(|index| inner.effects().get(index).cloned())
                {
                    inner.plugin_command(PluginCommand::AddSlot {
                        plugin: plugin.id,
                        at: None,
                    });
                }
            }
        });
        view.on_remove({
            let inner = Rc::clone(self);
            move |index| {
                if let Some(slot) = inner.slot_at(index) {
                    inner.plugin_command(PluginCommand::RemoveSlot(slot));
                }
            }
        });
        view.on_move({
            let inner = Rc::clone(self);
            move |from, to| {
                if let (Some(slot), Some(to)) = (inner.slot_at(from), row(to)) {
                    inner.plugin_command(PluginCommand::MoveSlot { slot, to });
                }
            }
        });
        view.on_set_bypassed({
            let inner = Rc::clone(self);
            move |index, bypassed| {
                if let Some(slot) = inner.slot_at(index) {
                    inner.plugin_command(PluginCommand::SetBypassed { slot, bypassed });
                }
            }
        });
        view.on_enable({
            let inner = Rc::clone(self);
            move |index| {
                if let Some(slot) = inner.slot_at(index) {
                    inner.plugin_command(PluginCommand::EnableSlot(slot));
                }
            }
        });
        view.on_picked({
            let inner = Rc::clone(self);
            move |index| inner.set_panel_target(inner.slot_at(index).map(Target::Slot))
        });

        let panel = window.global::<ui::Panel>();
        panel.on_moved({
            let inner = Rc::clone(self);
            move |param, position| {
                inner.set_panel_param(param, |param| value_from_slider(param, position));
            }
        });
        panel.on_typed({
            let inner = Rc::clone(self);
            move |param, text| {
                inner.set_panel_param(param, |param| value_from_text(param, &text));
            }
        });
        panel.on_toggled({
            let inner = Rc::clone(self);
            move |param, on| inner.set_panel_param(param, |_| Some(ParamValue::Toggle(on)))
        });
        panel.on_chosen({
            let inner = Rc::clone(self);
            move |param, choice| {
                inner.set_panel_param(param, |_| {
                    u32::try_from(choice).ok().map(ParamValue::Choice)
                });
            }
        });
        panel.on_reset({
            let inner = Rc::clone(self);
            move |param| inner.set_panel_param(param, |param| Some(default_of(param)))
        });
        panel.on_reset_all({
            let inner = Rc::clone(self);
            move || {
                let count = inner
                    .panel_subject()
                    .map_or(0, |(plugin, _)| plugin.params.len());
                for param in 0..count {
                    inner.set_panel_param(param as i32, |param| Some(default_of(param)));
                }
            }
        });
        panel.on_apply_preset({
            let inner = Rc::clone(self);
            move |index| {
                inner.preset_command(index, |target, _, name| PluginCommand::ApplyPreset {
                    target,
                    name,
                })
            }
        });
        panel.on_delete_preset({
            let inner = Rc::clone(self);
            move |index| {
                inner.preset_command(index, |_, plugin, name| PluginCommand::DeletePreset {
                    plugin,
                    name,
                });
            }
        });
        panel.on_save_preset({
            let inner = Rc::clone(self);
            move |name| {
                let target = inner.panel_target.borrow().clone();
                let name = name.trim().to_owned();
                if let Some(target) = target
                    && !name.is_empty()
                {
                    inner.plugin_command(PluginCommand::SavePreset { target, name });
                }
            }
        });
    }

    /// Sends a command about the preset in a row of the panel.
    fn preset_command(
        &self,
        index: i32,
        command: impl FnOnce(Target, String, String) -> PluginCommand,
    ) {
        let Some(target) = self.panel_target.borrow().clone() else {
            return;
        };
        let Some((plugin, _)) = self.panel_subject() else {
            return;
        };
        let preset =
            row(index).and_then(|index| self.panel_presets(&plugin).into_iter().nth(index));
        if let Some((preset, _)) = preset {
            self.plugin_command(command(target, plugin.id, preset.name));
        }
    }
}
