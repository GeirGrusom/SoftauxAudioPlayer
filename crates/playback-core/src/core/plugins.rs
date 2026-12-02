//! Plugin configuration: the DSP chain, the visualizer, the decoders, their
//! parameters and presets.
//!
//! Playback Core holds the configuration. The instances are made and held
//! elsewhere, reached through [`PluginPort`].

use std::path::PathBuf;

use softaux_plugin_host::params::{default_of, fit, in_order};

use super::Core;
use crate::persist::SavedFile;
use crate::ports::{ChainEntry, EnginePort, LibraryPort, PluginPort, PluginReport};
use crate::state::{
    ChainSlot, Change, DecoderConfig, Notice, ParamValue, ParamValues, PluginInfo, PluginKind,
    PluginPresets, PluginSettings, Plugins, Preset, SlotId, SlotStatus,
};

/// The plugin whose parameters or presets a command is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// The plugin in a chain slot.
    Slot(SlotId),
    /// A visualizer plugin, by id.
    Visualizer(String),
    /// A decoder plugin, by id.
    Decoder(String),
    /// A stretcher plugin, by id.
    Stretcher(String),
}

/// What the listener asks for about plugins.
#[derive(Debug, Clone, PartialEq)]
pub enum PluginCommand {
    /// Adds a DSP plugin to the chain, at an index or at the end.
    AddSlot {
        plugin: String,
        at: Option<usize>,
    },
    RemoveSlot(SlotId),
    MoveSlot {
        slot: SlotId,
        to: usize,
    },
    SetBypassed {
        slot: SlotId,
        bypassed: bool,
    },
    /// Tries a slot again that was switched off.
    EnableSlot(SlotId),
    SetParam {
        target: Target,
        param: String,
        value: ParamValue,
    },
    /// Chooses the visualizer that draws, or none.
    SelectVisualizer(Option<String>),
    ShowVisualizer(bool),
    SetDecoderEnabled {
        plugin: String,
        enabled: bool,
    },
    /// Puts these decoders first in the order of preference, in this order.
    SetDecoderPreference(Vec<String>),
    /// Saves the target's current parameter values under a name. A preset
    /// of the listener's with that name is replaced.
    SavePreset {
        target: Target,
        name: String,
    },
    /// Sets the target's parameters from a preset: the listener's with that
    /// name, or else the one that ships with the plugin.
    ApplyPreset {
        target: Target,
        name: String,
    },
    /// Deletes one of the listener's presets.
    DeletePreset {
        plugin: String,
        name: String,
    },
    /// Installs a plugin from a package file.
    Install(PathBuf),
    /// Removes an installed plugin, by id.
    Remove(String),
}

/// Sets a value in a list of values by parameter id.
fn store(values: &mut ParamValues, param: &str, value: ParamValue) {
    match values.iter_mut().find(|(id, _)| id == param) {
        Some(stored) => stored.1 = value,
        None => values.push((param.to_owned(), value)),
    }
}

/// Every parameter of a plugin with its value: the stored one, or the
/// default.
fn all_values(plugin: &PluginInfo, stored: &ParamValues) -> ParamValues {
    plugin
        .params
        .iter()
        .map(|param| param.id.clone())
        .zip(in_order(&plugin.params, stored))
        .collect()
}

impl<E: EnginePort + PluginPort, L: LibraryPort> Core<E, L> {
    fn publish_chain(&mut self, before: &[ChainSlot]) {
        if self.state.chain != before {
            self.publish(Change::Chain(self.state.chain.clone()));
        }
    }

    /// Changes the chain and publishes it if that changed it.
    fn update_chain(&mut self, update: impl FnOnce(&mut Vec<ChainSlot>)) {
        let before = self.state.chain.clone();
        update(&mut self.state.chain);
        self.publish_chain(&before);
    }

    fn slot(&self, slot: SlotId) -> Option<&ChainSlot> {
        self.state
            .chain
            .iter()
            .find(|candidate| candidate.id == slot)
    }

    fn is_preparing(&self, slot: SlotId) -> bool {
        self.preparing
            .iter()
            .any(|(_, preparing)| *preparing == slot)
    }

    /// The installed plugin with this id, when it is of this kind.
    fn plugin_of_kind(&self, id: &str, kind: PluginKind) -> Option<&PluginInfo> {
        self.state
            .plugins
            .get(id)
            .filter(|plugin| plugin.kind == kind)
    }

    /// Gives the engine the chain: every slot that has an instance.
    fn send_chain(&mut self) {
        let chain: Vec<ChainEntry> = self
            .state
            .chain
            .iter()
            .filter(|slot| self.ready.contains(&slot.id))
            .map(|slot| ChainEntry {
                slot: slot.id,
                bypassed: slot.bypassed,
            })
            .collect();
        self.engine.set_chain(&chain);
    }

    /// Sets a slot's status from what is known about it. A slot whose
    /// plugin is not installed is missing, whatever else was true of it. A
    /// slot that is switched off stays so.
    fn refresh_status(&mut self, slot: SlotId) {
        let Some(current) = self.slot(slot) else {
            return;
        };
        let installed = self
            .plugin_of_kind(&current.plugin, PluginKind::Dsp)
            .is_some();
        let status = if !installed {
            SlotStatus::Missing
        } else if matches!(current.status, SlotStatus::SwitchedOff(_)) {
            return;
        } else if !self.ready.contains(&slot) {
            SlotStatus::Preparing
        } else if current.bypassed {
            SlotStatus::Bypassed
        } else {
            SlotStatus::Active
        };
        self.update_chain(|chain| {
            if let Some(slot) = chain.iter_mut().find(|candidate| candidate.id == slot) {
                slot.status = status;
            }
        });
    }

    /// Asks for an instance for a slot. The slot's plugin is installed.
    fn start_prepare(&mut self, slot: SlotId) {
        let Some(current) = self.slot(slot) else {
            return;
        };
        let Some(plugin) = self.plugin_of_kind(&current.plugin, PluginKind::Dsp) else {
            return;
        };
        let id = plugin.id.clone();
        let version = plugin.version.clone();
        let params = in_order(&plugin.params, &current.params);
        let ticket = self.ticket();
        self.preparing.retain(|(_, preparing)| *preparing != slot);
        self.preparing.push((ticket, slot));
        self.update_chain(|chain| {
            if let Some(slot) = chain.iter_mut().find(|candidate| candidate.id == slot) {
                slot.version = version;
            }
        });
        self.requested_values.insert(slot, params.clone());
        let state = self.slot_states.get(&slot).map(Vec::as_slice);
        self.engine.prepare(ticket, slot, &id, &params, state);
    }

    /// Called when an answer to a prepare has been dealt with: gives the
    /// engine the chain, and once nothing is being made ready any more, lets
    /// playback carry on if it was held for the chain.
    fn chain_progressed(&mut self) {
        if self.resume_pending {
            if self.preparing.is_empty() {
                self.resume_pending = false;
                self.send_chain();
                self.engine.carry_on();
            }
        } else {
            self.send_chain();
        }
    }

    /// The parameter values stored for the target, and the plugin they
    /// belong to.
    pub(super) fn target_values(&self, target: &Target) -> Option<(&PluginInfo, ParamValues)> {
        match target {
            Target::Slot(slot) => {
                let slot = self.slot(*slot)?;
                let plugin = self.plugin_of_kind(&slot.plugin, PluginKind::Dsp)?;
                Some((plugin, slot.params.clone()))
            }
            Target::Visualizer(id) => {
                let plugin = self.plugin_of_kind(id, PluginKind::Visualizer)?;
                let stored = self
                    .state
                    .visualizer
                    .settings
                    .iter()
                    .find(|settings| settings.plugin == *id)
                    .map(|settings| settings.params.clone())
                    .unwrap_or_default();
                Some((plugin, stored))
            }
            Target::Stretcher(id) => {
                let plugin = self.plugin_of_kind(id, PluginKind::Stretcher)?;
                let stored = self
                    .state
                    .rate
                    .settings
                    .iter()
                    .find(|settings| settings.plugin == *id)
                    .map(|settings| settings.params.clone())
                    .unwrap_or_default();
                Some((plugin, stored))
            }
            Target::Decoder(id) => {
                let plugin = self.plugin_of_kind(id, PluginKind::Decoder)?;
                let stored = self
                    .state
                    .decoders
                    .iter()
                    .find(|decoder| decoder.plugin == *id)
                    .map(|decoder| decoder.params.clone())
                    .unwrap_or_default();
                Some((plugin, stored))
            }
        }
    }

    /// Brings a value into the parameter's range, stores it, publishes it
    /// and forwards it to where the plugin runs.
    fn set_param(&mut self, target: &Target, param: &str, value: ParamValue) {
        let Some((plugin, stored)) = self.target_values(target) else {
            return;
        };
        let Some(index) = plugin
            .params
            .iter()
            .position(|candidate| candidate.id == param)
        else {
            return;
        };
        let Some(value) = fit(&plugin.params[index], value) else {
            return;
        };
        let mut values = all_values(plugin, &stored);
        if values[index].1 == value && values == stored {
            return;
        }
        store(&mut values, param, value);
        let in_order: Vec<ParamValue> = values.iter().map(|(_, value)| *value).collect();
        let index = index as u32;
        match target {
            Target::Slot(slot) => {
                let slot = *slot;
                self.update_chain(|chain| {
                    if let Some(slot) = chain.iter_mut().find(|candidate| candidate.id == slot) {
                        slot.params = values;
                    }
                });
                if self.ready.contains(&slot) {
                    self.engine.set_slot_param(slot, index, value);
                }
            }
            Target::Visualizer(id) => {
                let settings = &mut self.state.visualizer.settings;
                match settings.iter_mut().find(|settings| settings.plugin == *id) {
                    Some(settings) => settings.params = values,
                    None => settings.push(PluginSettings {
                        plugin: id.clone(),
                        params: values,
                    }),
                }
                self.publish(Change::Visualizer(self.state.visualizer.clone()));
                if self.state.visualizer.selected.as_ref() == Some(id) {
                    self.engine.set_visualizer_param(index, value);
                }
            }
            Target::Stretcher(id) => {
                let id = id.clone();
                let in_use = self.state.rate.stretcher.as_ref() == Some(&id);
                self.update_rate(|rate| {
                    match rate
                        .settings
                        .iter_mut()
                        .find(|settings| settings.plugin == id)
                    {
                        Some(settings) => settings.params = values,
                        None => rate.settings.push(PluginSettings {
                            plugin: id,
                            params: values,
                        }),
                    }
                });
                // The engine makes its stretcher anew with the values, and
                // starts what is playing again: not while a control moves.
                if in_use {
                    self.stretcher_params_set();
                }
            }
            Target::Decoder(id) => {
                if let Some(decoder) = self
                    .state
                    .decoders
                    .iter_mut()
                    .find(|decoder| decoder.plugin == *id)
                {
                    decoder.params = values;
                }
                self.publish(Change::Decoders(self.state.decoders.clone()));
                self.engine.set_decoder_params(id, &in_order);
            }
        }
    }

    /// Tells the Visualization Host which visualizer draws: the selected
    /// one when it is installed.
    fn send_visualizer(&mut self) {
        let selected = self
            .state
            .visualizer
            .selected
            .clone()
            .map(Target::Visualizer)
            .and_then(|target| {
                let (plugin, stored) = self.target_values(&target)?;
                Some((plugin.id.clone(), in_order(&plugin.params, &stored)))
            });
        match selected {
            Some((id, params)) => self.engine.set_visualizer(Some(&id), &params),
            None => self.engine.set_visualizer(None, &[]),
        }
    }

    fn scanned(&mut self, plugins: Plugins) {
        // What was to be played before the decoders were there is played
        // now.
        self.plugins_known = true;
        if let Some(entry) = self.deferred_load.take() {
            self.ask_for(entry, super::Purpose::Play);
        }
        if self.state.plugins != plugins {
            self.state.plugins = plugins;
            self.publish(Change::Plugins(self.state.plugins.clone()));
        }
        self.pick_stretcher();

        // Without a decoder nothing can be played, and the listener is
        // told so: now, and whoever starts listening later.
        let has_decoder = self
            .state
            .plugins
            .installed
            .iter()
            .any(|plugin| plugin.kind == PluginKind::Decoder);
        let told = self.startup_notices.contains(&Notice::NoFormats);
        if has_decoder {
            self.startup_notices
                .retain(|notice| *notice != Notice::NoFormats);
        } else if !told {
            self.startup_notices.push(Notice::NoFormats);
            self.publish(Change::Notice(Notice::NoFormats));
        }

        // Decoders: one that is new is enabled, with its defaults. The
        // settings of one that is gone are kept for when it returns.
        let before = self.state.decoders.clone();
        let installed: Vec<(String, ParamValues)> = self
            .state
            .plugins
            .installed
            .iter()
            .filter(|plugin| plugin.kind == PluginKind::Decoder)
            .map(|plugin| (plugin.id.clone(), all_values(plugin, &Vec::new())))
            .collect();
        for (id, defaults) in &installed {
            if !self
                .state
                .decoders
                .iter()
                .any(|decoder| decoder.plugin == *id)
            {
                self.state.decoders.push(DecoderConfig {
                    plugin: id.clone(),
                    enabled: true,
                    params: defaults.clone(),
                });
            }
        }
        if self.state.decoders != before {
            self.publish(Change::Decoders(self.state.decoders.clone()));
        }
        let preference: Vec<String> = self
            .state
            .decoders
            .iter()
            .map(|decoder| decoder.plugin.clone())
            .collect();
        self.engine.set_decoder_preference(&preference);
        for decoder in self.state.decoders.clone() {
            if let Some((plugin, stored)) =
                self.target_values(&Target::Decoder(decoder.plugin.clone()))
            {
                let params = in_order(&plugin.params, &stored);
                self.engine
                    .set_decoder_enabled(&decoder.plugin, decoder.enabled);
                self.engine.set_decoder_params(&decoder.plugin, &params);
            }
        }

        // The chain: a slot whose plugin has gone is kept as missing, and
        // one whose plugin is there and has no instance is made ready.
        let mut chain_changed = false;
        for slot in self.state.chain.clone() {
            let installed = self.plugin_of_kind(&slot.plugin, PluginKind::Dsp).is_some();
            let switched_off = matches!(slot.status, SlotStatus::SwitchedOff(_));
            // The slot holds a value for every parameter the plugin has
            // now, in the plugin's order.
            if let Some((plugin, stored)) = self.target_values(&Target::Slot(slot.id)) {
                let values = all_values(plugin, &stored);
                self.update_chain(|chain| {
                    if let Some(slot) = chain.iter_mut().find(|candidate| candidate.id == slot.id) {
                        slot.params = values;
                    }
                });
            }
            if !installed {
                if self.ready.contains(&slot.id) {
                    self.ready.retain(|ready| *ready != slot.id);
                    chain_changed = true;
                } else if self.is_preparing(slot.id) {
                    self.preparing
                        .retain(|(_, preparing)| *preparing != slot.id);
                    self.engine.discard(slot.id);
                }
            } else if !switched_off && !self.ready.contains(&slot.id) && !self.is_preparing(slot.id)
            {
                self.start_prepare(slot.id);
            }
            self.refresh_status(slot.id);
        }
        if chain_changed {
            self.send_chain();
        }

        self.send_visualizer();
    }

    /// Handles a report about plugins. A report about something that is no
    /// longer there changes nothing.
    pub(super) fn plugin_report(&mut self, report: PluginReport) {
        match report {
            PluginReport::Scanned(plugins) => self.scanned(plugins),
            PluginReport::Prepared {
                ticket,
                slot,
                result,
            } => {
                let Some(index) = self
                    .preparing
                    .iter()
                    .position(|(awaited, _)| *awaited == ticket)
                else {
                    // Nobody waits for this instance. A newer request for
                    // the same slot replaces it by itself.
                    if result.is_ok() && !self.is_preparing(slot) {
                        self.engine.discard(slot);
                    }
                    return;
                };
                self.preparing.remove(index);
                let requested = self.requested_values.remove(&slot);
                match result {
                    Ok(()) => {
                        // A parameter changed while the instance was being
                        // made: it has the old value, so another is made.
                        let current = self
                            .target_values(&Target::Slot(slot))
                            .map(|(plugin, stored)| in_order(&plugin.params, &stored));
                        if current.is_some() && current != requested {
                            self.engine.discard(slot);
                            self.start_prepare(slot);
                            return;
                        }
                        self.ready.push(slot);
                        self.refresh_status(slot);
                    }
                    Err(reason) => self.update_chain(|chain| {
                        if let Some(slot) = chain.iter_mut().find(|candidate| candidate.id == slot)
                        {
                            slot.status = SlotStatus::SwitchedOff(reason);
                        }
                    }),
                }
                self.chain_progressed();
            }
            PluginReport::SlotFault { slot, reason } => {
                let Some(plugin) = self.slot(slot).map(|slot| slot.plugin.clone()) else {
                    return;
                };
                self.update_chain(|chain| {
                    if let Some(slot) = chain.iter_mut().find(|candidate| candidate.id == slot) {
                        slot.status = SlotStatus::SwitchedOff(reason.clone());
                    }
                });
                // The instance is of no more use: the chain goes on without
                // it.
                if self.ready.contains(&slot) {
                    self.ready.retain(|ready| *ready != slot);
                    self.send_chain();
                }
                self.publish(Change::Notice(Notice::PluginSwitchedOff {
                    slot,
                    plugin,
                    reason,
                }));
            }
            PluginReport::SlotState { slot, state } => {
                if self.slot(slot).is_some() {
                    self.slot_states.insert(slot, state);
                    self.mark_dirty(SavedFile::Plugins);
                }
            }
            PluginReport::OutputReopened { format_changed } => {
                if format_changed {
                    // Every instance was made for the old format.
                    self.ready.clear();
                    self.preparing.clear();
                    for slot in self.state.chain.clone() {
                        if !matches!(slot.status, SlotStatus::SwitchedOff(_)) {
                            self.start_prepare(slot.id);
                        }
                        self.refresh_status(slot.id);
                    }
                }
                self.resume_pending = true;
                self.chain_progressed();
            }
            PluginReport::VisualizerStopped { reason } => {
                if let Some(plugin) = self.state.visualizer.selected.clone() {
                    self.publish(Change::Notice(Notice::VisualizerStopped { plugin, reason }));
                }
            }
            PluginReport::ChainLoad(load) => {
                // To the nearest hundredth, so that a steady load is not
                // published over and over.
                let rounded = |share: f32| (share * 100.0).round() / 100.0;
                let load = crate::state::ChainLoad {
                    total: rounded(load.total),
                    slowest: load.slowest.map(|(slot, share)| (slot, rounded(share))),
                };
                if self.state.chain_load != load {
                    self.state.chain_load = load;
                    self.publish(Change::ChainLoad(load));
                }
            }
            PluginReport::InstallFailed { package, reason } => {
                self.publish(Change::Notice(Notice::PluginInstallFailed {
                    package,
                    reason,
                }));
            }
            PluginReport::RemoveFailed { plugin, reason } => {
                self.publish(Change::Notice(Notice::PluginRemoveFailed {
                    plugin,
                    reason,
                }));
            }
        }
    }

    /// Handles a command about plugins. One that makes no sense in the
    /// current state changes nothing.
    pub(super) fn plugin_command(&mut self, command: PluginCommand) {
        match command {
            PluginCommand::AddSlot { plugin, at } => {
                let Some(info) = self.plugin_of_kind(&plugin, PluginKind::Dsp) else {
                    return;
                };
                let slot = ChainSlot {
                    id: SlotId(self.next_slot_id),
                    plugin,
                    version: info.version.clone(),
                    params: all_values(info, &Vec::new()),
                    bypassed: false,
                    status: SlotStatus::Preparing,
                };
                self.next_slot_id += 1;
                let id = slot.id;
                self.update_chain(|chain| {
                    let at = at.map_or(chain.len(), |at| at.min(chain.len()));
                    chain.insert(at, slot);
                });
                self.start_prepare(id);
            }
            PluginCommand::RemoveSlot(slot) => {
                if self.slot(slot).is_none() {
                    return;
                }
                self.update_chain(|chain| chain.retain(|candidate| candidate.id != slot));
                self.slot_states.remove(&slot);
                if self.ready.contains(&slot) {
                    self.ready.retain(|ready| *ready != slot);
                    self.send_chain();
                } else if self.is_preparing(slot) {
                    self.preparing.retain(|(_, preparing)| *preparing != slot);
                    self.engine.discard(slot);
                    self.chain_progressed();
                }
            }
            PluginCommand::MoveSlot { slot, to } => {
                let Some(from) = self
                    .state
                    .chain
                    .iter()
                    .position(|candidate| candidate.id == slot)
                else {
                    return;
                };
                let before = self.state.chain.clone();
                let moved = self.state.chain.remove(from);
                let to = to.min(self.state.chain.len());
                self.state.chain.insert(to, moved);
                if self.state.chain != before {
                    self.publish_chain(&before);
                    self.send_chain();
                }
            }
            PluginCommand::SetBypassed { slot, bypassed } => {
                if self
                    .slot(slot)
                    .is_none_or(|current| current.bypassed == bypassed)
                {
                    return;
                }
                let before = self.state.chain.clone();
                if let Some(slot) = self
                    .state
                    .chain
                    .iter_mut()
                    .find(|candidate| candidate.id == slot)
                {
                    slot.bypassed = bypassed;
                }
                self.refresh_status(slot);
                self.publish_chain(&before);
                if self.ready.contains(&slot) {
                    self.send_chain();
                }
            }
            PluginCommand::EnableSlot(slot) => {
                let switched_off = self
                    .slot(slot)
                    .is_some_and(|slot| matches!(slot.status, SlotStatus::SwitchedOff(_)));
                if !switched_off {
                    return;
                }
                self.update_chain(|chain| {
                    if let Some(slot) = chain.iter_mut().find(|candidate| candidate.id == slot) {
                        slot.status = SlotStatus::Preparing;
                    }
                });
                self.start_prepare(slot);
                self.refresh_status(slot);
            }
            PluginCommand::SetParam {
                target,
                param,
                value,
            } => self.set_param(&target, &param, value),
            PluginCommand::SelectVisualizer(selected) => {
                let known = selected
                    .as_ref()
                    .is_none_or(|id| self.plugin_of_kind(id, PluginKind::Visualizer).is_some());
                if !known || self.state.visualizer.selected == selected {
                    return;
                }
                self.state.visualizer.selected = selected;
                self.publish(Change::Visualizer(self.state.visualizer.clone()));
                self.send_visualizer();
            }
            PluginCommand::ShowVisualizer(shown) => {
                if self.state.visualizer.shown != shown {
                    self.state.visualizer.shown = shown;
                    self.publish(Change::Visualizer(self.state.visualizer.clone()));
                }
            }
            PluginCommand::SetDecoderEnabled { plugin, enabled } => {
                let Some(decoder) = self
                    .state
                    .decoders
                    .iter_mut()
                    .find(|decoder| decoder.plugin == plugin && decoder.enabled != enabled)
                else {
                    return;
                };
                decoder.enabled = enabled;
                self.publish(Change::Decoders(self.state.decoders.clone()));
                self.engine.set_decoder_enabled(&plugin, enabled);
            }
            PluginCommand::SetDecoderPreference(first) => {
                let before = self.state.decoders.clone();
                // Those named, in the order named, and then the rest as
                // they were.
                let place = |decoder: &DecoderConfig| {
                    first
                        .iter()
                        .position(|id| *id == decoder.plugin)
                        .unwrap_or(first.len())
                };
                self.state.decoders.sort_by_key(place);
                if self.state.decoders != before {
                    self.publish(Change::Decoders(self.state.decoders.clone()));
                    let preference: Vec<String> = self
                        .state
                        .decoders
                        .iter()
                        .map(|decoder| decoder.plugin.clone())
                        .collect();
                    self.engine.set_decoder_preference(&preference);
                }
            }
            PluginCommand::SavePreset { target, name } => {
                let Some((plugin, stored)) = self.target_values(&target) else {
                    return;
                };
                let id = plugin.id.clone();
                let preset = Preset {
                    name,
                    values: all_values(plugin, &stored),
                };
                let before = self.state.presets.clone();
                let presets = match self
                    .state
                    .presets
                    .iter_mut()
                    .find(|presets| presets.plugin == id)
                {
                    Some(presets) => &mut presets.presets,
                    None => {
                        self.state.presets.push(PluginPresets {
                            plugin: id,
                            presets: Vec::new(),
                        });
                        &mut self.state.presets.last_mut().expect("just pushed").presets
                    }
                };
                match presets
                    .iter_mut()
                    .find(|existing| existing.name == preset.name)
                {
                    Some(existing) => *existing = preset,
                    None => presets.push(preset),
                }
                if self.state.presets != before {
                    self.publish(Change::Presets(self.state.presets.clone()));
                }
            }
            PluginCommand::ApplyPreset { target, name } => {
                let Some((plugin, _)) = self.target_values(&target) else {
                    return;
                };
                let listeners = self
                    .state
                    .presets
                    .iter()
                    .find(|presets| presets.plugin == plugin.id)
                    .and_then(|presets| presets.presets.iter().find(|preset| preset.name == name));
                let Some(preset) = listeners
                    .or_else(|| plugin.presets.iter().find(|preset| preset.name == name))
                    .cloned()
                else {
                    return;
                };
                for (param, value) in preset.values {
                    self.set_param(&target, &param, value);
                }
            }
            PluginCommand::DeletePreset { plugin, name } => {
                let before = self.state.presets.clone();
                for presets in &mut self.state.presets {
                    if presets.plugin == plugin {
                        presets.presets.retain(|preset| preset.name != name);
                    }
                }
                self.state
                    .presets
                    .retain(|presets| !presets.presets.is_empty());
                if self.state.presets != before {
                    self.publish(Change::Presets(self.state.presets.clone()));
                }
            }
            PluginCommand::Install(package) => self.engine.install(&package),
            PluginCommand::Remove(plugin) => {
                if self.state.plugins.get(&plugin).is_some() {
                    self.engine.remove(&plugin);
                }
            }
        }
    }
}

/// The default value of every parameter of a plugin, by parameter id.
pub fn default_values(plugin: &PluginInfo) -> ParamValues {
    plugin
        .params
        .iter()
        .map(|param| (param.id.clone(), default_of(param)))
        .collect()
}
