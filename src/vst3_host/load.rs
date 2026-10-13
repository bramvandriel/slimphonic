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
    wired: WiredHost,
    /// The `BusKind` input bus exists (an audio one only if stereo) and
    /// was activated.
    pub(super) has_input: bool,
    param_ids: Vec<u32>,
    param_atomics: Vec<Arc<AtomicF32>>,
    pub(super) controls: Vec<EffectControl>,
    /// For the run loop's log lines.
    name: String,
}

/// The host objects `load_from_factory` wired to the plugin before its
/// state loaded; `Vst3Gui` takes them over.
pub(super) struct WiredHost {
    pub(super) readouts: Arc<crate::plugin_readouts::PluginReadouts>,
    /// Our `IComponentHandler`, installed on the controller (we hold one reference).
    pub(super) handler_ptr: *mut c_void,
    /// The context both `initialize()` calls got; `Vst3Gui` releases it.
    pub(super) host_app_ptr: *mut c_void,
    /// `IConnectionPoint` on each side of a split pair, our references.
    pub(super) component_connection: Option<*mut c_void>,
    pub(super) controller_connection: Option<*mut c_void>,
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

    // A refused `initialize` is released at once, never `terminate`d
    // (`ipluginbase.h`: "terminate is not called!").
    if (component_vtbl.initialize)(component_obj, host_app_ptr) != K_RESULT_OK {
        release(component_obj);
        release(host_app_ptr);
        return Err("IComponent::initialize failed".to_string());
    }
    // From here every failure goes through `b.fail`, the one unwind.
    let mut b = Bringup {
        host_app_ptr,
        component_obj,
        processor_obj: None,
        controller: None,
        controller_is_separate: false,
        handler_ptr: None,
        connections: None,
    };

    // Same-object controller first; else `getControllerClassId` names a
    // separate class (Surge XT Effects does this).
    b.controller = qi(component_obj, &IID_IEDIT_CONTROLLER);
    if b.controller.is_none() {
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
                if (controller_vtbl2.initialize)(controller_obj2, host_app_ptr) != K_RESULT_OK {
                    release(controller_obj2);
                    return Err(b.fail("IEditController::initialize failed"));
                }
                b.controller = Some(controller_obj2);
                b.controller_is_separate = true;
            }
        }
    }

    let Some(processor_obj) = qi(component_obj, &IID_IAUDIO_PROCESSOR) else {
        return Err(b.fail("plugin does not implement IAudioProcessor"));
    };
    b.processor_obj = Some(processor_obj);
    let processor_vtbl = &*(*(processor_obj as *const *const IAudioProcessorVtbl));

    if (processor_vtbl.can_process_sample_size)(processor_obj, SAMPLE_SIZE_32) != K_RESULT_TRUE {
        return Err(b.fail("plugin does not support 32-bit float processing"));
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
        return Err(b.fail(&format!(
            "plugin's main output bus isn't stereo (channel_count={})",
            out_info.channel_count
        )));
    }

    // The host's handler goes in before anything can call it, and a split
    // controller is connected to its component before either sees a state
    // or the component is activated (the spec's order; JUCE plugins send
    // messages through the connection while loading).
    let readouts: Arc<crate::plugin_readouts::PluginReadouts> = Arc::default();
    let handler_ptr = new_component_handler_raw(readouts.clone(), class.name);
    b.handler_ptr = Some(handler_ptr);
    if let Some(controller_obj) = b.controller {
        let controller_vtbl = &*(*(controller_obj as *const *const IEditControllerVtbl));
        (controller_vtbl.set_component_handler)(controller_obj, handler_ptr);
        if b.controller_is_separate {
            if let Some(cc) = qi(component_obj, &IID_ICONNECTION_POINT) {
                if let Some(cn) = qi(controller_obj, &IID_ICONNECTION_POINT) {
                    let cc_vtbl = &*(*(cc as *const *const IConnectionPointVtbl));
                    let cn_vtbl = &*(*(cn as *const *const IConnectionPointVtbl));
                    (cc_vtbl.connect)(cc, cn);
                    (cn_vtbl.connect)(cn, cc);
                    b.connections = Some((cc, cn));
                } else {
                    release(cc);
                }
            }
        }
    }

    // State. A saved one (a project reload) goes in the SDK's order:
    // `component.setState`, `controller.setComponentState` with the same
    // blob, `controller.setState` with its own. A fresh plugin's
    // controller is synced from the component's `getState` instead (some
    // plugins only populate their parameters after this), best-effort:
    // there is nothing to warn about. Each call gets a fresh stream at 0.
    // Whatever the plugin says about itself meanwhile (`setDirty`, values)
    // is the host's own doing and is ignored.
    let saved_refused = readouts.while_host_loads_state(|| {
        let accepted = |r: TResult| r == K_RESULT_OK || r == K_NOT_IMPLEMENTED;
        let mut refused = false;
        if let Some(saved) = saved_state {
            if !saved.component.is_empty() {
                let mut stream = MemBStreamObj::new(saved.component.clone());
                let ptr = &mut stream as *mut MemBStreamObj as *mut c_void;
                refused |= !accepted((component_vtbl.set_state)(component_obj, ptr));
                if let Some(controller_obj) = b.controller {
                    let controller_vtbl =
                        &*(*(controller_obj as *const *const IEditControllerVtbl));
                    let mut stream = MemBStreamObj::new(saved.component.clone());
                    let ptr = &mut stream as *mut MemBStreamObj as *mut c_void;
                    refused |=
                        !accepted((controller_vtbl.set_component_state)(controller_obj, ptr));
                }
            }
            if let (Some(controller_obj), Some(ctrl_bytes)) = (b.controller, &saved.controller) {
                let controller_vtbl = &*(*(controller_obj as *const *const IEditControllerVtbl));
                let mut stream = MemBStreamObj::new(ctrl_bytes.clone());
                let ptr = &mut stream as *mut MemBStreamObj as *mut c_void;
                refused |= !accepted((controller_vtbl.set_state)(controller_obj, ptr));
            }
        } else if let Some(controller_obj) = b.controller {
            let mut stream = MemBStreamObj::new(Vec::new());
            let ptr = &mut stream as *mut MemBStreamObj as *mut c_void;
            if (component_vtbl.get_state)(component_obj, ptr) == K_RESULT_OK {
                stream.pos = 0;
                let controller_vtbl = &*(*(controller_obj as *const *const IEditControllerVtbl));
                // Surge XT Effects returns `kNotImplemented`.
                (controller_vtbl.set_component_state)(controller_obj, ptr);
            }
        }
        refused
    });
    if saved_refused {
        crate::plugin_log::GLOBAL_LOG.push(
            clap_abi::CLAP_LOG_WARNING,
            &crate::plugin_log::LogName::new(class.name),
            b"refused its saved state; loaded with defaults",
        );
    }

    // Parameters, read as the plugin now holds them: a control starts at
    // the plugin's real value (what a state load just set), not its
    // default, with nothing "adopted" and no override latched.
    let mut param_ids = Vec::new();
    let mut param_atomics: Vec<Arc<AtomicF32>> = Vec::new();
    let mut controls = Vec::new();
    if let Some(controller_obj) = b.controller {
        let controller_vtbl = &*(*(controller_obj as *const *const IEditControllerVtbl));
        let count = (controller_vtbl.get_parameter_count)(controller_obj);
        for i in 0..count {
            let mut info: ParameterInfo = ParameterInfo::default();
            if (controller_vtbl.get_parameter_info)(controller_obj, i, &mut info) != K_RESULT_OK {
                continue;
            }
            let name = char16_to_string(&info.title);
            let default = info.default_normalized_value as f32;
            let current = (controller_vtbl.get_param_normalized)(controller_obj, info.id) as f32;
            let current = if current.is_finite() {
                current.clamp(0.0, 1.0)
            } else {
                default
            };
            param_ids.push(info.id);
            param_atomics.push(Arc::new(AtomicF32::new(current)));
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

    // Spec order: setupProcessing, activateBus, setActive, setProcessing.
    // JUCE runs prepareToPlay inside setActive(true) with whatever
    // setupProcessing last gave it. A refusal is a failed load, not a
    // plugin left half started.
    let mut setup = ProcessSetup {
        process_mode: 0,
        symbolic_sample_size: SAMPLE_SIZE_32,
        max_samples_per_block: max_block as i32,
        sample_rate: sample_rate as f64,
    };
    if (processor_vtbl.setup_processing)(processor_obj, &mut setup) != K_RESULT_OK {
        return Err(
            b.fail("IAudioProcessor::setupProcessing refused the sample rate or block size")
        );
    }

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
    if (component_vtbl.set_active)(component_obj, 1) != K_RESULT_OK {
        return Err(b.fail("IComponent::setActive refused"));
    }

    set_processing_as_audio_role(processor_obj, processor_vtbl, 1);

    // Read again: activating moves some plugins' own values (RipplerX's
    // controller does), and a control must start at what the plugin holds
    // when it goes live. Written straight into the atomics, before the
    // mirror is built from them, so nothing is pending or latched.
    if let Some(controller_obj) = b.controller {
        let controller_vtbl = &*(*(controller_obj as *const *const IEditControllerVtbl));
        for (atomic, &id) in param_atomics.iter().zip(&param_ids) {
            let live = (controller_vtbl.get_param_normalized)(controller_obj, id) as f32;
            if live.is_finite() {
                atomic.set(live.clamp(0.0, 1.0));
            }
        }
    }

    // What the plugin signalled while it was brought up is not news: the
    // values were just read, and a restart that re-activates or re-reads
    // I/O is what the bring-up itself was. Edits queued meanwhile are
    // dropped (their begin/end would latch an override), and the restart
    // bits a cycle covers are cleared; the ones the main thread handles
    // for free (values, titles, MIDI mapping) stay.
    let handler = &*(handler_ptr as *const HostComponentHandlerObj);
    while handler.edits.pop().is_some() {}
    handler.edits.take_dropped();
    let kept = handler
        .restart_flags
        .swap(0, std::sync::atomic::Ordering::AcqRel)
        & !CYCLE_COVERED_RESTART_BITS;
    readouts.take_attention();
    if kept != 0 {
        handler
            .restart_flags
            .fetch_or(kept, std::sync::atomic::Ordering::AcqRel);
        readouts.request_attention(
            crate::plugin_readouts::ATTENTION_RESTART
                | crate::plugin_readouts::ATTENTION_PARAM_EDIT,
        );
    }

    Ok(LoadedVst3 {
        lib,
        component_obj,
        processor_obj,
        processor_vtbl,
        controller: b.controller,
        controller_is_separate_object: b.controller_is_separate,
        wired: WiredHost {
            readouts,
            handler_ptr,
            host_app_ptr,
            component_connection: b.connections.map(|(cc, _)| cc),
            controller_connection: b.connections.map(|(_, cn)| cn),
        },
        has_input,
        param_ids,
        param_atomics,
        controls,
        name: class.name.to_string(),
    })
}

/// The `restartComponent` bits a deactivate/activate cycle (or an I/O
/// re-query) already covers: dropped after bring-up.
const CYCLE_COVERED_RESTART_BITS: i32 = RESTART_RELOAD_COMPONENT
    | RESTART_IO_CHANGED
    | RESTART_LATENCY_CHANGED
    | RESTART_PREFETCHABLE_SUPPORT_CHANGED;

/// What `load_from_factory` has built so far, so a failure at any step
/// unwinds through one function, in the one valid order.
struct Bringup {
    host_app_ptr: *mut c_void,
    /// Initialized.
    component_obj: *mut c_void,
    processor_obj: Option<*mut c_void>,
    controller: Option<*mut c_void>,
    controller_is_separate: bool,
    /// Installed on the controller (if any).
    handler_ptr: Option<*mut c_void>,
    /// `IConnectionPoint` on the component and on the controller.
    connections: Option<(*mut c_void, *mut c_void)>,
}

impl Bringup {
    /// Releases everything built, never started processing: disconnect,
    /// then the controller (handler cleared, `terminate` only for a
    /// separate object this load initialized), then the processor and the
    /// component (`terminate`, its `initialize` having succeeded), then
    /// the host objects. Returns `message` for the caller to `Err`.
    unsafe fn fail(self, message: &str) -> String {
        if let Some((cc, cn)) = self.connections {
            let cc_vtbl = &*(*(cc as *const *const IConnectionPointVtbl));
            let cn_vtbl = &*(*(cn as *const *const IConnectionPointVtbl));
            (cc_vtbl.disconnect)(cc, cn);
            (cn_vtbl.disconnect)(cn, cc);
            release(cc);
            release(cn);
        }
        if let (Some(controller), Some(_)) = (self.controller, self.handler_ptr) {
            let controller_vtbl = &*(*(controller as *const *const IEditControllerVtbl));
            (controller_vtbl.set_component_handler)(controller, std::ptr::null_mut());
        }
        cleanup_controller(self.controller, self.controller_is_separate);
        if let Some(processor) = self.processor_obj {
            release(processor);
        }
        let component_vtbl = &*(*(self.component_obj as *const *const IComponentVtbl));
        (component_vtbl.terminate)(self.component_obj);
        release(self.component_obj);
        if let Some(handler) = self.handler_ptr {
            release(handler);
        }
        release(self.host_app_ptr);
        message.to_string()
    }
}

impl LoadedVst3 {
    /// Wraps the instance in its `Vst3Core` (warmed up) and builds its
    /// `Vst3Gui`, which takes over the controller and the host objects.
    pub(super) unsafe fn finish(
        self,
        sample_rate: u32,
        max_block: usize,
        stereo_in: bool,
    ) -> Vst3Parts {
        // Built from the atomics as `load_from_factory` read them, so each
        // value counts as delivered: the plugin already holds it.
        let params = ParamMirror::new(self.param_atomics);
        let core = Arc::new(Vst3Core {
            component_obj: self.component_obj,
            processor_obj: self.processor_obj,
            processor_vtbl: self.processor_vtbl,
            stereo_in,
            active: std::sync::atomic::AtomicBool::new(true),
            processing: std::sync::atomic::AtomicBool::new(true),
            _lib: self.lib,
        });
        core.warm_up(sample_rate, max_block);
        let gui = build_vst3_gui(
            core.clone(),
            self.wired,
            self.controller,
            self.controller_is_separate_object,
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
