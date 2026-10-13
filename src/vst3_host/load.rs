//! `load_vst3`: the COM bring-up `instantiate` and `instantiate_instrument`
//! share.

use super::*;

// ============================================================
// Instantiation
// ============================================================

/// The input bus a class is brought up with: an effect's audio input
/// (used only if stereo) or an instrument's event input.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum BusKind {
    Audio,
    Event,
}

/// A class `load_vst3` brought up to processing, before its `Vst3Core`
/// and `Vst3Gui` exist. Owns raw COM references with no `Drop`, so it
/// must reach `finish`: nothing between the two may fail.
pub(super) struct LoadedVst3 {
    lib: Arc<LeakedLibrary>,
    component_obj: *mut c_void,
    processor_obj: *mut c_void,
    processor_vtbl: *const IAudioProcessorVtbl,
    pub(super) controller: Option<*mut c_void>,
    controller_is_separate_object: bool,
    host_app_ptr: *mut c_void,
    /// The `BusKind` input bus exists (an audio one only if stereo) and
    /// was activated.
    pub(super) has_input: bool,
    param_ids: Vec<u32>,
    param_atomics: Vec<Arc<AtomicF32>>,
    pub(super) controls: Vec<EffectControl>,
    /// For the run loop's log lines.
    name: String,
}

/// What `LoadedVst3::finish` hands each kind's tail.
pub(super) struct Vst3Parts {
    pub(super) core: Arc<Vst3Core>,
    pub(super) gui: Box<Vst3Gui>,
    pub(super) param_ids: Vec<u32>,
    pub(super) params: ParamMirror,
    pub(super) controls: Vec<EffectControl>,
}

/// Releases the controller `load_vst3` got on a failure path. A separate
/// controller object was `initialize`d by `load_vst3` itself, so the spec
/// requires `terminate` before the release; a same-object one shares the
/// component's, which the caller terminates.
pub(super) unsafe fn cleanup_controller(controller: Option<*mut c_void>, is_separate: bool) {
    let Some(controller) = controller else {
        return;
    };
    if is_separate {
        let controller_vtbl = &*(*(controller as *const *const IEditControllerVtbl));
        (controller_vtbl.terminate)(controller);
    }
    release(controller);
}

/// Loads `info`'s bundle for real (never unloaded), instantiates its
/// class and brings it up through the spec's sequence (`initialize` ->
/// `setupProcessing` -> `activateBus` -> `setActive` -> `setProcessing`),
/// with `input` as its input bus: what `instantiate` and
/// `instantiate_instrument` share. Every failure releases what was
/// created so far. The caller holds `VST3_ENTRY_LOCK`.
pub(super) unsafe fn load_vst3(
    info: &Vst3PluginInfo,
    sample_rate: u32,
    max_block: usize,
    saved_state: Option<&Vst3SavedState>,
    input: BusKind,
) -> Result<LoadedVst3, String> {
    let lib = Arc::new(LeakedLibrary::new(
        open_library_eager(&info.so_path).map_err(|e| e.to_string())?,
    ));
    crate::plugin_library::note_kept_open(&info.so_path);
    let module_entry: libloading::os::unix::Symbol<ModuleEntryFn> =
        lib.get(b"ModuleEntry\0").map_err(|e| e.to_string())?;
    let get_factory: libloading::os::unix::Symbol<GetPluginFactoryFn> =
        lib.get(b"GetPluginFactory\0").map_err(|e| e.to_string())?;
    // `ModuleEntry` needs a raw handle for this module; `dlopen` on an
    // already-open path is refcounted, so a second short-lived `Library`
    // supplies one without consuming `lib`.
    let handle_probe = open_library_eager(&info.so_path).map_err(|e| e.to_string())?;
    let raw = handle_probe.into_raw();
    if !(module_entry)(raw) {
        let _ = libloading::os::unix::Library::from_raw(raw);
        return Err("ModuleEntry failed".to_string());
    }
    let _ = libloading::os::unix::Library::from_raw(raw); // balance the refcount

    let factory_ptr = (get_factory)();
    if factory_ptr.is_null() {
        return Err("GetPluginFactory returned null".to_string());
    }
    load_from_factory(
        lib,
        factory_ptr as *mut c_void,
        FactoryClass {
            name: &info.name,
            class_id: &info.class_id,
        },
        sample_rate,
        max_block,
        saved_state,
        input,
    )
}

/// Which class of a factory to bring up, and what to call it in logs.
pub(super) struct FactoryClass<'a> {
    pub(super) name: &'a str,
    pub(super) class_id: &'a TUid,
}

/// The COM bring-up behind `load_vst3`, from an already-obtained
/// `IPluginFactory` (its `createInstance` makes the `class_id` component):
/// the seam the tests' fake plugin (`fake_plugin.rs`) goes through, so it
/// sees the exact calls a real load makes. `lib` is kept alive for the
/// instance's lifetime. The caller holds `VST3_ENTRY_LOCK`.
pub(super) unsafe fn load_from_factory(
    lib: Arc<LeakedLibrary>,
    factory_obj: *mut c_void,
    class: FactoryClass,
    sample_rate: u32,
    max_block: usize,
    saved_state: Option<&Vst3SavedState>,
    input: BusKind,
) -> Result<LoadedVst3, String> {
    let factory_vtbl = &*(*(factory_obj as *const *const IPluginFactoryVtbl));

    // The `context` every `initialize()` below gets, real rather than
    // null (`plans/20260920.Vst3Gui.md`'s "Why a GUI needs more than
    // createView", point 2) -- a split controller allocates the
    // `IMessage` it connects through by asking this. Released either
    // on an early failure below, or by `Vst3Gui::drop` once it's part
    // of one.
    let host_app_ptr = new_host_application_raw();

    let mut component_obj: *mut c_void = std::ptr::null_mut();
    let r = (factory_vtbl.create_instance)(
        factory_obj,
        class.class_id,
        &IID_ICOMPONENT,
        &mut component_obj,
    );
    if r != K_RESULT_OK || component_obj.is_null() {
        release(host_app_ptr);
        return Err("createInstance (IComponent) failed".to_string());
    }
    let component_vtbl = &*(*(component_obj as *const *const IComponentVtbl));

    if (component_vtbl.initialize)(component_obj, host_app_ptr) != K_RESULT_OK {
        release(component_obj);
        release(host_app_ptr);
        return Err("IComponent::initialize failed".to_string());
    }

    // Same-object controller first; else `getControllerClassId` names a
    // separate class (Surge XT Effects does this).
    let mut controller = qi(component_obj, &IID_IEDIT_CONTROLLER);
    let mut controller_is_separate_object = false;
    if controller.is_none() {
        let mut controller_cid: TUid = [0; 16];
        if (component_vtbl.get_controller_class_id)(component_obj, &mut controller_cid)
            == K_RESULT_OK
            && controller_cid != [0u8; 16]
        {
            let mut controller_obj2: *mut c_void = std::ptr::null_mut();
            if (factory_vtbl.create_instance)(
                factory_obj,
                &controller_cid,
                &IID_IEDIT_CONTROLLER,
                &mut controller_obj2,
            ) == K_RESULT_OK
                && !controller_obj2.is_null()
            {
                let controller_vtbl2 = &*(*(controller_obj2 as *const *const IEditControllerVtbl));
                if (controller_vtbl2.initialize)(controller_obj2, host_app_ptr) == K_RESULT_OK {
                    controller = Some(controller_obj2);
                    controller_is_separate_object = true;
                } else {
                    release(controller_obj2);
                }
            }
        }
    }

    // `saved_state` present (a project reload): restore in the SDK-
    // prescribed order -- `component.setState`, then `controller.
    // setComponentState` with the same blob, then `controller.
    // setState` with its own -- instead of the best-effort round
    // trip below. Otherwise fall back to `getState` ->
    // `setComponentState`: some plugins only populate their
    // parameter list after this.
    if let Some(saved) = saved_state {
        let mut comp_state = Box::new(MemBStreamObj {
            vtbl: &MEM_BSTREAM_VTBL,
            data: saved.component.clone(),
            pos: 0,
        });
        let comp_state_ptr = comp_state.as_mut() as *mut MemBStreamObj as *mut c_void;
        (component_vtbl.set_state)(component_obj, comp_state_ptr);
        if let Some(controller_obj) = controller {
            let controller_vtbl = &*(*(controller_obj as *const *const IEditControllerVtbl));
            comp_state.pos = 0;
            (controller_vtbl.set_component_state)(controller_obj, comp_state_ptr);
            if let Some(ctrl_bytes) = &saved.controller {
                let mut ctrl_state = Box::new(MemBStreamObj {
                    vtbl: &MEM_BSTREAM_VTBL,
                    data: ctrl_bytes.clone(),
                    pos: 0,
                });
                let ctrl_state_ptr = ctrl_state.as_mut() as *mut MemBStreamObj as *mut c_void;
                (controller_vtbl.set_state)(controller_obj, ctrl_state_ptr);
            }
        }
    } else if let Some(controller_obj) = controller {
        let mut state = Box::new(MemBStreamObj {
            vtbl: &MEM_BSTREAM_VTBL,
            data: Vec::new(),
            pos: 0,
        });
        let state_ptr = state.as_mut() as *mut MemBStreamObj as *mut c_void;
        if (component_vtbl.get_state)(component_obj, state_ptr) == K_RESULT_OK {
            state.pos = 0;
            let controller_vtbl = &*(*(controller_obj as *const *const IEditControllerVtbl));
            // Best-effort: Surge XT Effects returns `kNotImplemented`.
            (controller_vtbl.set_component_state)(controller_obj, state_ptr);
        }
    }

    let Some(processor_obj) = qi(component_obj, &IID_IAUDIO_PROCESSOR) else {
        cleanup_controller(controller, controller_is_separate_object);
        (component_vtbl.terminate)(component_obj);
        release(component_obj);
        release(host_app_ptr);
        return Err("plugin does not implement IAudioProcessor".to_string());
    };
    let processor_vtbl = &*(*(processor_obj as *const *const IAudioProcessorVtbl));

    if (processor_vtbl.can_process_sample_size)(processor_obj, SAMPLE_SIZE_32) != K_RESULT_TRUE {
        release(processor_obj);
        cleanup_controller(controller, controller_is_separate_object);
        (component_vtbl.terminate)(component_obj);
        release(component_obj);
        release(host_app_ptr);
        return Err("plugin does not support 32-bit float processing".to_string());
    }

    // An effect's audio input, queried before the output.
    let stereo_audio_in = input == BusKind::Audio && {
        let mut in_info = BusInfo::default();
        (component_vtbl.get_bus_count)(component_obj, MEDIA_TYPE_AUDIO, BUS_DIRECTION_INPUT) > 0
            && (component_vtbl.get_bus_info)(
                component_obj,
                MEDIA_TYPE_AUDIO,
                BUS_DIRECTION_INPUT,
                0,
                &mut in_info,
            ) == K_RESULT_OK
            && in_info.channel_count == 2
    };
    let mut out_info = BusInfo::default();
    let has_out =
        (component_vtbl.get_bus_count)(component_obj, MEDIA_TYPE_AUDIO, BUS_DIRECTION_OUTPUT) > 0
            && (component_vtbl.get_bus_info)(
                component_obj,
                MEDIA_TYPE_AUDIO,
                BUS_DIRECTION_OUTPUT,
                0,
                &mut out_info,
            ) == K_RESULT_OK;
    // One main stereo output bus: anything else is declined.
    if !has_out || out_info.channel_count != 2 {
        release(processor_obj);
        cleanup_controller(controller, controller_is_separate_object);
        (component_vtbl.terminate)(component_obj);
        release(component_obj);
        release(host_app_ptr);
        return Err(format!(
            "plugin's main output bus isn't stereo (channel_count={})",
            out_info.channel_count
        ));
    }

    // Spec order: setupProcessing, activateBus, setActive, setProcessing.
    // JUCE runs prepareToPlay inside setActive(true) with whatever
    // setupProcessing last gave it.
    let mut setup = ProcessSetup {
        process_mode: 0,
        symbolic_sample_size: SAMPLE_SIZE_32,
        max_samples_per_block: max_block as i32,
        sample_rate: sample_rate as f64,
    };
    (processor_vtbl.setup_processing)(processor_obj, &mut setup);

    let (has_input, input_media_type) = match input {
        BusKind::Audio => (stereo_audio_in, MEDIA_TYPE_AUDIO),
        BusKind::Event => (
            (component_vtbl.get_bus_count)(component_obj, MEDIA_TYPE_EVENT, BUS_DIRECTION_INPUT)
                > 0,
            MEDIA_TYPE_EVENT,
        ),
    };
    if has_input {
        (component_vtbl.activate_bus)(component_obj, input_media_type, BUS_DIRECTION_INPUT, 0, 1);
    }
    (component_vtbl.activate_bus)(component_obj, MEDIA_TYPE_AUDIO, BUS_DIRECTION_OUTPUT, 0, 1);
    (component_vtbl.set_active)(component_obj, 1);

    set_processing_as_audio_role(processor_obj, processor_vtbl, 1);

    // Parameters, if a controller was found.
    let mut param_ids = Vec::new();
    let mut param_atomics: Vec<Arc<AtomicF32>> = Vec::new();
    let mut controls = Vec::new();
    if let Some(controller_obj) = controller {
        let controller_vtbl = &*(*(controller_obj as *const *const IEditControllerVtbl));
        let count = (controller_vtbl.get_parameter_count)(controller_obj);
        for i in 0..count {
            let mut info: ParameterInfo = ParameterInfo::default();
            if (controller_vtbl.get_parameter_info)(controller_obj, i, &mut info) != K_RESULT_OK {
                continue;
            }
            let name = char16_to_string(&info.title);
            let default = info.default_normalized_value as f32;
            param_ids.push(info.id);
            param_atomics.push(Arc::new(AtomicF32::new(default)));
            // VST3 parameters are always normalized 0..=1, exactly what
            // the generic slider panel expects.
            controls.push(
                EffectControl::new(
                    name,
                    param_atomics.last().unwrap().clone(),
                    0.0,
                    1.0,
                    default,
                )
                .with_meta(crate::effects::ControlMeta {
                    flags: crate::effects::ControlFlags::from_vst3(info.flags),
                    ..Default::default()
                }),
            );
        }
    }

    Ok(LoadedVst3 {
        lib,
        component_obj,
        processor_obj,
        processor_vtbl,
        controller,
        controller_is_separate_object,
        host_app_ptr,
        has_input,
        param_ids,
        param_atomics,
        controls,
        name: class.name.to_string(),
    })
}

impl LoadedVst3 {
    /// Wraps the instance in its `Vst3Core` (warmed up) and builds its
    /// `Vst3Gui`, which takes over the controller and the host context.
    pub(super) unsafe fn finish(
        self,
        sample_rate: u32,
        max_block: usize,
        stereo_in: bool,
    ) -> Vst3Parts {
        let params = ParamMirror::new(self.param_atomics);
        let core = Arc::new(Vst3Core {
            component_obj: self.component_obj,
            processor_obj: self.processor_obj,
            processor_vtbl: self.processor_vtbl,
            stereo_in,
            _lib: self.lib,
        });
        core.warm_up(sample_rate, max_block);
        let gui = build_vst3_gui(
            core.clone(),
            self.controller,
            self.controller_is_separate_object,
            self.host_app_ptr,
            self.param_ids.clone(),
            self.controls.clone(),
            &self.name,
        );
        Vst3Parts {
            core,
            gui,
            param_ids: self.param_ids,
            params,
            controls: self.controls,
        }
    }
}
