use super::*;
use crate::clap_host::{instantiate, plugins_in_file, ClapEffect};
use std::cell::RefCell;

fn plugin(dir: &str, file: &str) -> crate::clap_host::ClapPluginInfo {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("plugins")
        .join(dir)
        .join(file);
    plugins_in_file(&path)
        .unwrap_or_default()
        .into_iter()
        .next()
        .expect("committed")
}

fn probe() -> (Box<dyn effects::Effect>, Vec<effects::EffectControl>) {
    instantiate(
        &plugin("slimphonic_test_probe", "test_probe.clap"),
        48_000,
        512,
    )
    .expect("loads")
}

fn draw(
    controls: &[effects::EffectControl],
    main: Option<&RefCell<&mut crate::clap_host::ClapMainThread>>,
    frames: usize,
) -> DrawnRows {
    let call_main = |f: &mut dyn FnMut(&mut dyn crate::plugin_gui::NativeGui)| {
        f(&mut **main.unwrap().borrow_mut());
    };
    let ctx = crate::fonts::context();
    let mut drawn = DrawnRows::default();
    for frame in 0..frames {
        let input = egui::RawInput {
            time: Some(frame as f64 * 0.05),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                drawn = generic_control_list(
                    ui,
                    controls,
                    &|_| false,
                    main.map(|_| &call_main as MainThreadCall),
                    false,
                );
            });
        });
    }
    drawn
}

#[test]
fn each_flag_gets_its_widget_and_hidden_is_skipped_without_renumbering() {
    let (_effect, controls) = probe();
    let drawn = draw(&controls, None, 2);
    use RowKind::*;
    assert_eq!(
        drawn.rows,
        [
            (0, Slider),
            (2, ReadOnly),
            (3, Bypass),
            (4, Slider),
            (5, Stepped),
            (6, Stepped),
            (7, Stepped),
            (8, Stepped),
            (9, Stepped),
            (10, Stepped),
            (11, Stepped)
        ],
        "index 1 (Hidden) is absent, every other row keeps its index"
    );
    assert_eq!(controls.len(), 12);
    assert_eq!(&*controls[1].name(), "Hidden");
    assert_eq!(&*controls[6].name(), "Shape");
}

#[test]
fn modules_become_headers_and_a_moduleless_plugin_stays_flat() {
    let (_effect, controls) = probe();
    let drawn = draw(&controls, None, 1);
    assert_eq!(
        drawn.headers,
        ["Probe/Flags", "Probe/Enum", "Probe/Control"]
    );
    let plain: Vec<_> = ["A", "B"]
        .iter()
        .map(|n| {
            effects::EffectControl::new(
                n.to_string(),
                Arc::new(crate::atomic_value::AtomicF32::new(0.0)),
                0.0,
                1.0,
                0.0,
            )
        })
        .collect();
    let drawn = draw(&plain, None, 1);
    assert!(drawn.headers.is_empty());
    assert_eq!(drawn.rows.len(), 2);
}

#[test]
fn an_enum_shows_the_plugin_text_and_asks_once_per_value() {
    let (mut effect, controls) = probe();
    let main = effect
        .as_any_mut()
        .downcast_mut::<ClapEffect>()
        .unwrap()
        .main_thread_mut()
        .unwrap();
    controls[6].value.set(1.0);
    assert_eq!(main.param_text(6, 1.0).as_deref(), Some("Saw"));
    assert_eq!(main.param_text(6, 1.0).as_deref(), Some("Saw"));
    assert_eq!(main.text_queries, 1, "the second ask is a compare");
    assert_eq!(main.param_text(6, 2.0).as_deref(), Some("Square"));
    assert_eq!(main.text_queries, 2, "a new value is asked once");
    let cell = RefCell::new(main);
    draw(&controls, Some(&cell), 1);
    let after_one_frame = cell.borrow().text_queries;
    draw(&controls, Some(&cell), 4);
    assert_eq!(
        cell.borrow().text_queries,
        after_one_frame,
        "more frames over unchanged values ask the plugin nothing"
    );
}

#[test]
fn the_parametric_eq_type_param_shows_its_names() {
    let (mut effect, controls) = instantiate(
        &plugin("slimphonic_parametric_eq", "parametric_eq.clap"),
        48_000,
        512,
    )
    .expect("loads");
    let index = controls
        .iter()
        .position(|c| c.has_name("Band 1 Type"))
        .expect("Band 1 Type");
    assert!(row_kind(controls[index].flags()) == RowKind::Stepped);
    let main = effect
        .as_any_mut()
        .downcast_mut::<ClapEffect>()
        .unwrap()
        .main_thread_mut()
        .unwrap();
    assert_eq!(main.param_text(index, 0.0).as_deref(), Some("Off"));
    assert_eq!(main.param_text(index, 5.0).as_deref(), Some("Peaking"));
}
