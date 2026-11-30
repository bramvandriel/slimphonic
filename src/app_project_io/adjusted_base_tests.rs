use super::*;
use crate::automation::ClipMode;
use crate::AnyPluginInfo;
use eframe::egui;

/// Removes the project folder, even when an assert fails.
struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

/// Sets every saved parameter named `name` in `json` to `value`.
fn set_saved_param(json: &mut serde_json::Value, name: &str, value: f64) {
    match json {
        serde_json::Value::Array(items) => {
            if items.len() == 2 && items[0] == name {
                items[1] = value.into();
            }
            items
                .iter_mut()
                .for_each(|i| set_saved_param(i, name, value));
        }
        serde_json::Value::Object(map) => map
            .values_mut()
            .for_each(|v| set_saved_param(v, name, value)),
        _ => {}
    }
}

fn threshold(app: &SlimphonicApp) -> f32 {
    app.tracks[0].track.effects.snapshot()[0]
        .controls
        .iter()
        .find(|c| c.has_name("Threshold"))
        .expect("the Gate's Threshold")
        .value
        .get()
}

/// The plugin's state blob holds the heard sample (-20); the saved parameter value is the
/// base (-5). The saved value is applied over the blob, with an Add lane over the control or
/// not (an autosave while playing pairs fresh values with an older blob).
#[test]
fn a_project_opened_with_an_adjusting_lane_keeps_the_saved_base() {
    crate::settings::with_temp_config_home(|| {
        let dir =
            Dir(std::env::temp_dir()
                .join(format!("slimphonic_adjusted_base_{}", std::process::id())));
        std::fs::remove_dir_all(&dir.0).ok();
        std::fs::create_dir_all(&dir.0).unwrap();
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let idx = app.add_empty_instrument_track();
        let gate = crate::clap_host::plugins_in_file(&crate::plugin_library::bundled_clap(
            "slimphonic_gate",
            "gate.clap",
        ))
        .expect("the bundled Gate scans")
        .remove(0);
        let chain = app.tracks[idx].track.clone();
        app.add_effect_to_chain(&chain.effects, &AnyPluginInfo::from_arc(Arc::new(gate)));
        let slot = chain.effects.snapshot()[0].clone();
        let (index, control) = slot
            .controls
            .iter()
            .enumerate()
            .find(|(_, c)| c.has_name("Threshold"))
            .expect("the Gate's Threshold");
        control.value.set(-20.0);
        let auto = app.add_automation_track();
        let target = parameters::ParameterId::PluginParam(
            parameters::ParameterOwner::TrackEffect(app.tracks[idx].id, slot.id),
            index,
        );
        assert!(app.tracks[auto].add_automation_target(target));
        app.resolve_targets();
        let clip = app.create_automation_clip(4.0);
        app.automation_library
            .iter_mut()
            .find(|c| c.id == clip)
            .unwrap()
            .mode = ClipMode::Add;
        app.create_automation_instance(auto, clip, 0.0);
        app.save_project_as(dir.0.clone()).expect("save");

        let path = dir.0.join("project.json");
        let mut json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        set_saved_param(&mut json, "Threshold", -5.0);
        std::fs::write(&path, json.to_string()).unwrap();

        let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
        reopened.open_project(dir.0.clone()).expect("open");
        assert!((threshold(&reopened) - -5.0).abs() < 1e-3, "the base");

        // The same project with the lane's clip made Absolute: the saved value wins there too.
        let mut json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        set_saved_param(&mut json, "Threshold", -5.0);
        let library = json["automation_library"].as_array_mut().unwrap();
        library[0]["mode"] = "absolute".into();
        std::fs::write(&path, json.to_string()).unwrap();
        let mut absolute = SlimphonicApp::new(egui::Context::default(), None, None);
        absolute.open_project(dir.0.clone()).expect("open");
        assert!(
            (threshold(&absolute) - -5.0).abs() < 1e-3,
            "the saved value"
        );
    });
}
