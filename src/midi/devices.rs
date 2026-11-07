//! The MIDI devices, inputs and outputs: stable ids that survive
//! replugging, a registry that remembers absent devices and never reuses
//! an index, and the pure hotplug diff. The registry is plain data;
//! `MidiManager` does the connecting. An input and an output with one name
//! are two entries: the id rules are shared, the lookups say which side.

use crate::settings::MidiDeviceSetting;

/// Which way a port's data flows, as seen from this app.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Direction {
    /// Notes come in (what every device was before outputs existed).
    #[default]
    Input,
    Output,
}

/// The computer keyboard's registry index: always present, never a port.
pub(crate) const KEYBOARD_INDEX: u16 = 1;
const KEYBOARD_ID: &str = "Computer keyboard";

/// A device's identity across replugs, hubs and sessions: its ALSA port
/// name without the trailing ` <client>:<port>` numbers (those change with
/// the plug order), plus ` #2`, ` #3` for identical devices.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct DeviceId(String);

impl DeviceId {
    pub(crate) fn new(id: impl Into<String>) -> Self {
        DeviceId(id.into())
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }

    /// The part after the last `:` ("Midi Through Port-0"), for the narrow
    /// places a device is named.
    pub(crate) fn short_label(&self) -> &str {
        self.0.rsplit(':').next().unwrap_or(&self.0).trim()
    }
}

/// midir 0.10 names an ALSA port `"<client>:<port name> <client id>:<port id>"`;
/// only the final ` \d+:\d+` goes, so a port name containing digits or colons
/// stays whole.
pub(crate) fn device_id_from_port_name(name: &str) -> DeviceId {
    DeviceId(match split_numbers(name) {
        Some((base, _)) => base.to_string(),
        None => name.to_string(),
    })
}

/// `"<base> <client>:<port>"` split into the base and the client number.
fn split_numbers(name: &str) -> Option<(&str, u32)> {
    let (base, numbers) = name.rsplit_once(' ')?;
    let (client, port) = numbers.split_once(':')?;
    let all_digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !all_digits(client) || !all_digits(port) {
        return None;
    }
    Some((base, client.parse().ok()?))
}

/// ALSA clients below 16 are the kernel's (14 = Midi Through) and 128 and up
/// are other applications: connected only when the user turns them on.
pub(crate) fn software_client(client: u32) -> bool {
    !(16..128).contains(&client)
}

/// The names of the input ports now present; a trait so tests feed strings.
pub(crate) trait PortSource {
    fn input_port_names(&self) -> Vec<String>;
}

/// The system's ports, minus this process's own.
pub(crate) struct SystemPorts;

impl PortSource for SystemPorts {
    fn input_port_names(&self) -> Vec<String> {
        super::input_port_names()
    }
}

impl PortSource for Vec<String> {
    fn input_port_names(&self) -> Vec<String> {
        self.clone()
    }
}

/// `(added, removed)`: the ports in `now` but not `known`, and the reverse.
pub(crate) fn hotplug_diff(known: &[String], now: &[String]) -> (Vec<String>, Vec<String>) {
    let added = now.iter().filter(|n| !known.contains(n)).cloned().collect();
    let removed = known.iter().filter(|k| !now.contains(k)).cloned().collect();
    (added, removed)
}

#[derive(Clone, Debug)]
pub(crate) struct DeviceEntry {
    pub id: DeviceId,
    pub direction: Direction,
    /// 1-based, stable for the session, never reused. What `LiveSource`
    /// carries; 0 is "not recordable".
    pub index: u16,
    pub enabled: bool,
    pub present: bool,
    /// Per-note bend, pressure and timbre from member channels (`midi/mpe.rs`).
    pub mpe: bool,
    pub software: bool,
    /// The current full ALSA name while present.
    pub port_name: Option<String>,
    pub last_seen_unix: u64,
}

#[derive(Debug)]
pub(crate) struct DeviceRegistry {
    entries: Vec<DeviceEntry>,
}

impl Default for DeviceRegistry {
    fn default() -> Self {
        Self {
            entries: vec![DeviceEntry {
                id: DeviceId(KEYBOARD_ID.to_string()),
                direction: Direction::Input,
                index: KEYBOARD_INDEX,
                enabled: true,
                present: true,
                mpe: false,
                software: false,
                port_name: None,
                last_seen_unix: 0,
            }],
        }
    }
}

impl DeviceRegistry {
    /// A registry holding the remembered devices, all absent, with their
    /// saved enabled flags.
    pub(crate) fn from_settings(saved: &[MidiDeviceSetting]) -> Self {
        let mut registry = Self::default();
        for device in saved {
            let id = DeviceId(device.id.clone());
            if registry.find(device.direction, &id).is_some() {
                continue;
            }
            let index = registry.next_index();
            registry.entries.push(DeviceEntry {
                id,
                direction: device.direction,
                index,
                enabled: device.enabled,
                present: false,
                mpe: device.mpe,
                software: false,
                port_name: None,
                last_seen_unix: device.last_seen_unix,
            });
        }
        registry
    }

    pub(crate) fn to_settings(&self) -> Vec<MidiDeviceSetting> {
        self.entries
            .iter()
            .filter(|e| e.index != KEYBOARD_INDEX)
            .map(|e| MidiDeviceSetting {
                id: e.id.as_str().to_string(),
                direction: e.direction,
                enabled: e.enabled,
                mpe: e.mpe,
                last_seen_unix: e.last_seen_unix,
            })
            .collect()
    }

    fn next_index(&self) -> u16 {
        self.entries.iter().map(|e| e.index).max().unwrap_or(0) + 1
    }

    #[cfg_attr(not(test), allow(dead_code))] // the tests read the whole list
    pub(crate) fn entries(&self) -> &[DeviceEntry] {
        &self.entries
    }

    /// The input devices, the computer keyboard included.
    pub(crate) fn inputs(&self) -> impl Iterator<Item = &DeviceEntry> {
        self.entries
            .iter()
            .filter(|e| e.direction == Direction::Input)
    }

    /// The device list's rows: every input port device, present ones first,
    /// then the absent ones (greyed), each group in index order.
    pub(crate) fn listed(&self) -> Vec<&DeviceEntry> {
        let ports = || self.inputs().filter(|e| e.index != KEYBOARD_INDEX);
        ports()
            .filter(|e| e.present)
            .chain(ports().filter(|e| !e.present))
            .collect()
    }

    /// The computer keyboard's entry.
    pub(crate) fn keyboard(&self) -> Option<&DeviceEntry> {
        self.entry(KEYBOARD_INDEX)
    }

    pub(crate) fn entry(&self, index: u16) -> Option<&DeviceEntry> {
        self.entries.iter().find(|e| e.index == index)
    }

    pub(crate) fn entry_mut(&mut self, index: u16) -> Option<&mut DeviceEntry> {
        self.entries.iter_mut().find(|e| e.index == index)
    }

    fn find(&self, direction: Direction, id: &DeviceId) -> Option<u16> {
        self.entries
            .iter()
            .find(|e| e.direction == direction && &e.id == id)
            .map(|e| e.index)
    }

    /// The index of the input `id`.
    #[cfg_attr(not(test), allow(dead_code))] // the tests look inputs up by id
    pub(crate) fn index_of(&self, id: &DeviceId) -> Option<u16> {
        self.find(Direction::Input, id)
    }

    /// The index of the output `id`.
    #[allow(dead_code)] // read by the Output Bus (U4b)
    pub(crate) fn output_index_of(&self, id: &DeviceId) -> Option<u16> {
        self.find(Direction::Output, id)
    }

    /// Forgets the absent input `id`; true when it was removed.
    pub(crate) fn remove_absent(&mut self, id: &DeviceId) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| {
            &e.id != id || e.direction != Direction::Input || e.present || e.index == KEYBOARD_INDEX
        });
        self.entries.len() != before
    }

    /// The index of the input `id` while it is plugged in.
    pub(crate) fn present_index_of(&self, id: &DeviceId) -> Option<u16> {
        self.entries
            .iter()
            .find(|e| e.direction == Direction::Input && &e.id == id && e.present)
            .map(|e| e.index)
    }

    /// The output `id`'s current full port name while it is plugged in.
    #[allow(dead_code)] // read by the Output Bus (U4b)
    pub(crate) fn output_port_name(&self, id: &DeviceId) -> Option<&str> {
        self.entries
            .iter()
            .find(|e| e.direction == Direction::Output && &e.id == id && e.present)
            .and_then(|e| e.port_name.as_deref())
    }

    pub(crate) fn mark_seen(&mut self, index: u16, unix: u64) {
        if let Some(entry) = self.entry_mut(index) {
            entry.last_seen_unix = unix;
        }
    }

    /// Takes the port list as it is now: marks devices present or absent and
    /// creates entries for new ids (absent ones stay remembered, keeping
    /// their index). Returns `(became present, became absent)` as indices;
    /// a device whose port changed (a replug on another client number) is in
    /// both, so the caller reconnects it.
    pub(crate) fn observe_ports(&mut self, ports: &[String]) -> (Vec<u16>, Vec<u16>) {
        self.observe(Direction::Input, ports)
    }

    /// `observe_ports` for the output ports; inputs are left alone.
    #[allow(dead_code)] // read by the Output Bus (U4b)
    pub(crate) fn observe_output_ports(&mut self, ports: &[String]) -> (Vec<u16>, Vec<u16>) {
        self.observe(Direction::Output, ports)
    }

    fn observe(&mut self, direction: Direction, ports: &[String]) -> (Vec<u16>, Vec<u16>) {
        let now = ids_for_ports(ports);
        let mut removed = Vec::new();
        for entry in self
            .entries
            .iter_mut()
            .filter(|e| e.index != KEYBOARD_INDEX && e.direction == direction)
        {
            let still = now
                .iter()
                .any(|(id, name, _)| *id == entry.id && entry.port_name.as_ref() == Some(name));
            if entry.present && !still {
                entry.present = false;
                entry.port_name = None;
                removed.push(entry.index);
            }
        }
        let mut added = Vec::new();
        for (id, name, client) in now {
            let index = match self.find(direction, &id) {
                Some(index) => index,
                None => {
                    let index = self.next_index();
                    let software = software_client(client);
                    self.entries.push(DeviceEntry {
                        id,
                        direction,
                        index,
                        enabled: !software,
                        present: false,
                        mpe: false,
                        software,
                        port_name: None,
                        last_seen_unix: 0,
                    });
                    index
                }
            };
            let entry = self.entry_mut(index).expect("just found or pushed");
            entry.software = software_client(client);
            if !entry.present {
                entry.present = true;
                entry.port_name = Some(name);
                added.push(index);
            }
        }
        (added, removed)
    }
}

/// Each port as `(id, full name, client number)`; identical devices get
/// ` #2`, ` #3` in client-number order.
pub(crate) fn ids_for_ports(ports: &[String]) -> Vec<(DeviceId, String, u32)> {
    let mut sorted: Vec<(DeviceId, String, u32)> = ports
        .iter()
        .map(|name| {
            let client = split_numbers(name).map_or(0, |(_, c)| c);
            (device_id_from_port_name(name), name.clone(), client)
        })
        .collect();
    sorted.sort_by_key(|(_, _, client)| *client);
    let mut seen: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
    for (id, _, _) in &mut sorted {
        let count = seen.entry(id.0.clone()).or_insert(0);
        *count += 1;
        if *count > 1 {
            id.0 = format!("{} #{count}", id.0);
        }
    }
    sorted
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    #[test]
    fn device_id_from_real_port_strings() {
        let own = super::super::own_client_name("clock out");
        assert_eq!(
            device_id_from_port_name("Midi Through:Midi Through Port-0 14:0").as_str(),
            "Midi Through:Midi Through Port-0"
        );
        assert_eq!(
            device_id_from_port_name(&format!("{own}:clock out 130:0")).as_str(),
            format!("{own}:clock out")
        );
        assert_eq!(
            device_id_from_port_name("Arturia KeyStep 32:Arturia KeyStep 32 MIDI 1 24:0").as_str(),
            "Arturia KeyStep 32:Arturia KeyStep 32 MIDI 1"
        );
        assert_eq!(
            device_id_from_port_name("No numbers here").as_str(),
            "No numbers here"
        );
        assert_eq!(
            device_id_from_port_name("Midi Through:Midi Through Port-0 14:0").short_label(),
            "Midi Through Port-0"
        );
    }

    #[test]
    fn software_ports_off_by_default() {
        assert!(software_client(14));
        assert!(!software_client(20));
        assert!(software_client(128));
        let mut registry = DeviceRegistry::default();
        registry.observe_ports(&s(&[
            "Midi Through:Midi Through Port-0 14:0",
            "KeyStep:KeyStep MIDI 1 20:0",
        ]));
        let enabled: Vec<_> = registry.entries().iter().map(|e| e.enabled).collect();
        assert_eq!(
            enabled,
            vec![true, false, true],
            "keyboard, through, hardware"
        );
    }

    #[test]
    fn duplicate_devices_get_hash2() {
        let ids: Vec<_> = ids_for_ports(&s(&["Pad:Pad MIDI 1 25:0", "Pad:Pad MIDI 1 24:0"]))
            .into_iter()
            .map(|(id, name, _)| (id.as_str().to_string(), name))
            .collect();
        assert_eq!(
            ids,
            vec![
                (
                    "Pad:Pad MIDI 1".to_string(),
                    "Pad:Pad MIDI 1 24:0".to_string()
                ),
                (
                    "Pad:Pad MIDI 1 #2".to_string(),
                    "Pad:Pad MIDI 1 25:0".to_string()
                ),
            ]
        );
    }

    #[test]
    fn hotplug_diff_adds_and_removes() {
        let (added, removed) = hotplug_diff(&s(&["a", "b"]), &s(&["b", "c"]));
        assert_eq!((added, removed), (s(&["c"]), s(&["a"])));
        assert_eq!(hotplug_diff(&s(&["a"]), &s(&["a"])), (vec![], vec![]));
        let source: Vec<String> = s(&["x"]);
        assert_eq!(PortSource::input_port_names(&source), s(&["x"]));
    }

    #[test]
    fn registry_keeps_absent_devices_and_their_index() {
        let mut registry = DeviceRegistry::default();
        let key = "KeyStep:KeyStep MIDI 1 20:0";
        let (added, _) = registry.observe_ports(&s(&[key, "Pad:Pad MIDI 1 21:0"]));
        assert_eq!(added, vec![2, 3]);
        let (added, removed) = registry.observe_ports(&s(&["Pad:Pad MIDI 1 21:0"]));
        assert_eq!((added, removed), (vec![], vec![2]));
        assert!(!registry.entry(2).unwrap().present);
        assert_eq!(
            registry.entries().len(),
            3,
            "the absent device is remembered"
        );
        // Replugged on another client number: the same id, the same index.
        let (added, _) =
            registry.observe_ports(&s(&["KeyStep:KeyStep MIDI 1 30:0", "Pad:Pad MIDI 1 21:0"]));
        assert_eq!(added, vec![2]);
        assert_eq!(
            registry.entry(2).unwrap().port_name.as_deref(),
            Some("KeyStep:KeyStep MIDI 1 30:0")
        );
        // A new device never takes a used index.
        registry.observe_ports(&s(&["New:New 40:0"]));
        assert_eq!(registry.entry(4).unwrap().id.as_str(), "New:New");
        assert_eq!(
            registry.index_of(&DeviceId("Computer keyboard".into())),
            Some(1)
        );
    }

    #[test]
    fn computer_keyboard_is_device_one() {
        let registry = DeviceRegistry::default();
        let keyboard = registry.entry(KEYBOARD_INDEX).unwrap();
        assert_eq!(keyboard.id.as_str(), "Computer keyboard");
        assert!(keyboard.present && keyboard.enabled);
        assert!(
            registry.to_settings().is_empty(),
            "it is not remembered as a port"
        );
    }

    #[test]
    fn saved_flags_come_back_with_their_devices_absent() {
        let saved = vec![MidiDeviceSetting {
            id: "Pad:Pad MIDI 1".into(),
            direction: Direction::Input,
            enabled: false,
            mpe: true,
            last_seen_unix: 5,
        }];
        let mut registry = DeviceRegistry::from_settings(&saved);
        assert!(!registry.entry(2).unwrap().present);
        registry.observe_ports(&s(&["Pad:Pad MIDI 1 21:0"]));
        let pad = registry.entry(2).unwrap();
        assert!(
            pad.present && !pad.enabled,
            "the saved choice wins over the default"
        );
        assert_eq!(registry.to_settings(), saved);
    }

    #[test]
    fn device_list_popup_lists_present_then_absent() {
        let mut registry = DeviceRegistry::default();
        registry.observe_ports(&s(&["A:A 20:0", "B:B 21:0", "C:C 22:0"]));
        registry.observe_ports(&s(&["B:B 21:0", "C:C 22:0"]));
        let order: Vec<&str> = registry.listed().iter().map(|e| e.id.as_str()).collect();
        assert_eq!(
            order,
            vec!["B:B", "C:C", "A:A"],
            "no keyboard row, absent last"
        );
    }

    #[test]
    fn an_output_port_keeps_its_id_across_a_rescan() {
        let mut registry = DeviceRegistry::default();
        registry.observe_output_ports(&s(&["Synth:Synth MIDI 1 24:0"]));
        let id = DeviceId::new("Synth:Synth MIDI 1");
        let index = registry.output_index_of(&id).unwrap();
        let (_, removed) = registry.observe_output_ports(&s(&[]));
        assert_eq!(removed, vec![index]);
        assert_eq!(registry.output_port_name(&id), None, "absent while away");
        // Back under another ALSA client number.
        let (added, _) = registry.observe_output_ports(&s(&["Synth:Synth MIDI 1 30:0"]));
        assert_eq!(added, vec![index]);
        assert_eq!(registry.output_index_of(&id), Some(index));
        assert_eq!(
            registry.output_port_name(&id),
            Some("Synth:Synth MIDI 1 30:0")
        );
        let saved = registry.to_settings();
        assert_eq!(saved[0].direction, Direction::Output);
        let again = DeviceRegistry::from_settings(&saved);
        assert_eq!(again.output_index_of(&id), Some(index));
    }

    #[test]
    fn an_input_and_an_output_with_one_name_are_two_entries() {
        let mut registry = DeviceRegistry::default();
        let name = s(&["Box:Box MIDI 1 24:0"]);
        registry.observe_ports(&name);
        registry.observe_output_ports(&name);
        let id = DeviceId::new("Box:Box MIDI 1");
        let (input, output) = (registry.index_of(&id), registry.output_index_of(&id));
        assert!(input.is_some() && output.is_some() && input != output);
        // The output going away leaves the input present.
        registry.observe_output_ports(&s(&[]));
        assert!(registry.present_index_of(&id).is_some());
        assert_eq!(
            registry.listed().len(),
            1,
            "the input list shows no outputs"
        );
    }
}
