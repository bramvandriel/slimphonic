//! The I/O half of the XDND relay (`xdnd_relay.rs` is the logic, this file the X calls): the
//! relay window R and the `XdndProxy` property on the wrapper's window W that points the drag
//! source at it, the translation of ClientMessages and SelectionNotifys into the relay's
//! [`Incoming`], and the execution of each [`Outgoing`] it answers with.
//!
//! It fails closed: any X error, an unexpected reply or a vanished window logs one line
//! (`SLIMPHONIC_GUI_DEBUG`), takes our `XdndProxy` off W and leaves the relay off for this
//! window for good, so W goes back to winit's own XDND handling and the egui drop path. Every
//! request is answered inside the pump that read the message, which is the relay's ordering
//! contract. A property is only ever written on R and on W, never on a plugin's window.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::Instant;

use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ConnectionExt as _, CreateWindowAux, EventMask, GetPropertyReply,
    MapState, PropMode, SelectionNotifyEvent, WindowClass, SELECTION_NOTIFY_EVENT,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use super::xdnd_relay::{
    parse_client_message, Atoms, Incoming, Outgoing, Relay, RootRect, Selection, WindowNode,
    MAX_DEPTH, MAX_NODES, MAX_URI_LIST_BYTES, XDND_VERSION,
};

/// The environment switch that turns the relay off (`=0`) without a rebuild.
const RELAY_SWITCH: &str = "SLIMPHONIC_XDND_RELAY";
/// The most atoms read from a source's `XdndTypeList`.
const MAX_TYPES: usize = 64;

/// Whether the relay may run at all: on unless `SLIMPHONIC_XDND_RELAY` is set to an off spelling.
pub(super) fn relay_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::env_switch::read(RELAY_SWITCH);
        if !on {
            gui_debug!("xdnd: relay is off: {RELAY_SWITCH} is set to an off spelling");
        }
        on
    })
}

/// Every atom the I/O layer names, interned once per relay.
#[derive(Clone, Copy)]
struct XAtoms {
    relay: Atoms,
    aware: u32,
    proxy: u32,
    type_list: u32,
    selection: u32,
    /// The property our `ConvertSelection` asks the owner to write on R.
    property: u32,
    incr: u32,
}

impl XAtoms {
    fn intern(conn: &RustConnection) -> Result<Self, String> {
        let names: [&[u8]; 14] = [
            b"XdndAware",
            b"XdndProxy",
            b"XdndEnter",
            b"XdndPosition",
            b"XdndStatus",
            b"XdndLeave",
            b"XdndDrop",
            b"XdndFinished",
            b"XdndSelection",
            b"XdndTypeList",
            b"XdndActionCopy",
            b"text/uri-list",
            b"SLIMPHONIC_XDND",
            b"INCR",
        ];
        // All requests out before the first reply: one round trip.
        let cookies: Vec<_> = names
            .iter()
            .map(|name| conn.intern_atom(false, name))
            .collect();
        let mut atoms = [0u32; 14];
        for (slot, cookie) in atoms.iter_mut().zip(cookies) {
            *slot = cookie
                .map_err(|e| e.to_string())?
                .reply()
                .map_err(|e| e.to_string())?
                .atom;
        }
        let [aware, proxy, enter, position, status, leave, drop, finished, selection, type_list, action_copy, uri_list, property, incr] =
            atoms;
        Ok(Self {
            relay: Atoms {
                enter,
                position,
                status,
                leave,
                drop,
                finished,
                action_copy,
                uri_list,
            },
            aware,
            proxy,
            type_list,
            selection,
            property,
            incr,
        })
    }
}

/// One change to the `XdndProxy` property on a wrapper window.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum ProxyStep {
    Clear(u32),
    Set(u32),
}

/// What turns the proxy from `current` (the window it is written on, if any) into `wanted`:
/// nothing when they agree, so asking every frame costs no request.
pub(super) fn proxy_steps(current: Option<u32>, wanted: Option<u32>) -> Vec<ProxyStep> {
    match (current, wanted) {
        (a, b) if a == b => Vec::new(),
        (Some(old), Some(new)) => vec![ProxyStep::Clear(old), ProxyStep::Set(new)],
        (Some(old), None) => vec![ProxyStep::Clear(old)],
        (None, Some(new)) => vec![ProxyStep::Set(new)],
        (None, None) => Vec::new(),
    }
}

/// The message type and the five longs of a 32-bit ClientMessage; `None` for any other format.
pub(super) fn message_parts(event: &ClientMessageEvent) -> Option<(u32, [u32; 5])> {
    (event.format == 32).then(|| (event.type_, event.data.as_data32()))
}

/// The ClientMessage the relay's `Outgoing::ClientMessage` stands for, addressed to `to`.
pub(super) fn outgoing_event(to: u32, message_type: u32, data: [u32; 5]) -> ClientMessageEvent {
    ClientMessageEvent::new(32, to, message_type, data)
}

/// An `XdndAware` property's version; `None` when it is not one 32-bit ATOM value.
pub(super) fn aware_version(reply: &GetPropertyReply) -> Option<u32> {
    if reply.type_ != u32::from(AtomEnum::ATOM) {
        return None;
    }
    reply.value32()?.next()
}

/// A property reply for the log: "absent", or its type name and first value ("ATOM 5",
/// "WINDOW 0x400001"); a type with no 32-bit value reads "<type> (no 32-bit value)".
pub(super) fn describe_property(reply: &GetPropertyReply) -> String {
    if reply.type_ == u32::from(AtomEnum::NONE) {
        return "absent".into();
    }
    let kind = [
        (AtomEnum::ATOM, "ATOM"),
        (AtomEnum::CARDINAL, "CARDINAL"),
        (AtomEnum::INTEGER, "INTEGER"),
        (AtomEnum::WINDOW, "WINDOW"),
    ]
    .iter()
    .find(|(atom, _)| u32::from(*atom) == reply.type_)
    .map_or_else(
        || format!("atom {}", reply.type_),
        |(_, name)| (*name).to_string(),
    );
    match reply.value32().and_then(|mut v| v.next()) {
        Some(v) if kind == "WINDOW" => format!("{kind} {v:#x}"),
        Some(v) => format!("{kind} {v}"),
        None => format!("{kind} (no 32-bit value)"),
    }
}

/// A source's `XdndTypeList`, at most [`MAX_TYPES`] atoms; `None` when it is not 32-bit ATOMs.
pub(super) fn type_list_of(reply: &GetPropertyReply) -> Option<Vec<u32>> {
    if reply.type_ != u32::from(AtomEnum::ATOM) {
        return None;
    }
    Some(reply.value32()?.take(MAX_TYPES).collect())
}

/// What the owner wrote for our `ConvertSelection`: `INCR` (a chunked transfer) and a property
/// that is absent, not bytes, empty or longer than the cap are not taken.
pub(super) fn selection_of(reply: GetPropertyReply, incr: u32) -> Selection {
    if reply.type_ == incr {
        Selection::Incr
    } else if reply.format != 8 || reply.bytes_after > 0 || reply.value.is_empty() {
        Selection::Refused
    } else {
        Selection::Bytes(reply.value)
    }
}

/// Whether the relay takes a ClientMessage: an XDND message (one `parse_client_message` reads)
/// addressed to R, or to the wrapper window W the proxy stands in for. A proxied drag names the
/// original target W in the event's window field and is only delivered to R; a plugin window's
/// Status and Finished come to R with `window == R`.
pub(super) fn relay_takes(
    window: u32,
    r: u32,
    w: Option<u32>,
    message_type: u32,
    atoms: &Atoms,
) -> bool {
    (window == r || w == Some(window))
        && parse_client_message(atoms, message_type, [0; 5]).is_some()
}

/// A relay message's name for the log.
fn message_name(atoms: &Atoms, message_type: u32) -> &'static str {
    match message_type {
        t if t == atoms.enter => "XdndEnter",
        t if t == atoms.position => "XdndPosition",
        t if t == atoms.status => "XdndStatus",
        t if t == atoms.leave => "XdndLeave",
        t if t == atoms.drop => "XdndDrop",
        t if t == atoms.finished => "XdndFinished",
        _ => "message",
    }
}

/// The relay window, the proxy on W and the relay serving them; see the module comment.
pub(super) struct XdndIo {
    r: u32,
    root: u32,
    companion: u32,
    atoms: XAtoms,
    /// The wrapper window carrying our `XdndProxy`, with the relay that serves its drags.
    routed: Option<(u32, Relay)>,
    /// An error turned the relay off for good.
    failed: bool,
    /// Paths of drops the relay took itself, until `take_paths`.
    paths: Vec<PathBuf>,
    started: Instant,
    /// The target last logged for a Position and for a Status: those repeat on every pointer
    /// move, so only the first after a change is logged.
    logged_to: [Option<u32>; 2],
    /// The XDND message types logged as not taken since the last Enter, one line each.
    logged_refused: Vec<u32>,
    /// The window the relay forwards the current drag to, as the messages it sent say.
    forwarding: Option<u32>,
    /// Whether the relay has said, for this drag and target, who takes the drag.
    decision_logged: bool,
    /// Whether an accepting Status from a forwarded target reached the source this drag.
    accepted_status_relayed: bool,
    /// The targets whose first Status of this drag is logged.
    logged_status: Vec<u32>,
    /// The files of the offer in flight, and how the last one ended, until `take_offer_result`.
    offered: Vec<PathBuf>,
    offer_done: Option<(Vec<PathBuf>, bool)>,
}

impl XdndIo {
    /// Creates R (InputOnly, 1x1, never mapped, a child of the root) with `XdndAware = 5` and
    /// `XdndProxy = R`. Nothing is routed until `route`.
    pub(super) fn create(conn: &RustConnection, root: u32, companion: u32) -> Result<Self, String> {
        let atoms = XAtoms::intern(conn)?;
        let r = conn.generate_id().map_err(|e| e.to_string())?;
        conn.create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            r,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            x11rb::COPY_FROM_PARENT,
            &CreateWindowAux::new(),
        )
        .map_err(|e| e.to_string())?
        .check()
        .map_err(|e| e.to_string())?;
        conn.change_property32(
            PropMode::REPLACE,
            r,
            atoms.aware,
            AtomEnum::ATOM,
            &[XDND_VERSION],
        )
        .map_err(|e| e.to_string())?;
        conn.change_property32(PropMode::REPLACE, r, atoms.proxy, AtomEnum::WINDOW, &[r])
            .map_err(|e| e.to_string())?
            .check()
            .map_err(|e| e.to_string())?;
        gui_debug!("xdnd: relay window {r:#x} created for companion {companion:#x}");
        Ok(Self {
            r,
            root,
            companion,
            atoms,
            routed: None,
            failed: false,
            paths: Vec::new(),
            started: Instant::now(),
            logged_to: [None; 2],
            logged_refused: Vec::new(),
            forwarding: None,
            decision_logged: false,
            accepted_status_relayed: false,
            logged_status: Vec::new(),
            offered: Vec::new(),
            offer_done: None,
        })
    }

    /// Points the proxy at R on `wanted` (the wrapper window), or takes it off the window it
    /// is on. Idempotent; a failure to set it turns the relay off.
    pub(super) fn route(&mut self, conn: &RustConnection, wanted: Option<u32>) {
        if self.failed {
            return;
        }
        let current = self.routed.as_ref().map(|(w, _)| *w);
        for step in proxy_steps(current, wanted) {
            match step {
                ProxyStep::Clear(w) => {
                    self.routed = None;
                    let _ = conn.delete_property(w, self.atoms.proxy);
                    gui_debug!("xdnd: XdndProxy cleared on {w:#x}");
                }
                ProxyStep::Set(w) => {
                    let set = conn
                        .change_property32(
                            PropMode::REPLACE,
                            w,
                            self.atoms.proxy,
                            AtomEnum::WINDOW,
                            &[self.r],
                        )
                        .map_err(|e| e.to_string())
                        .and_then(|cookie| cookie.check().map_err(|e| e.to_string()));
                    match set {
                        Ok(()) => {
                            self.routed = Some((w, Relay::new(w, self.r, self.atoms.relay)));
                            gui_debug!("xdnd: XdndProxy = {:#x} set on {w:#x}", self.r);
                        }
                        Err(e) => {
                            self.fail(conn, &format!("setting XdndProxy on {w:#x}: {e}"));
                            return;
                        }
                    }
                }
            }
        }
        let _ = conn.flush();
    }

    /// Clears the proxy and destroys R.
    pub(super) fn destroy(&mut self, conn: &RustConnection) {
        self.route(conn, None);
        let _ = conn.destroy_window(self.r);
    }

    /// Whether a drag is in progress (the caller keeps frames coming for the timeout).
    pub(super) fn is_active(&self) -> bool {
        self.routed
            .as_ref()
            .is_some_and(|(_, relay)| relay.is_active())
    }

    /// The files of drops the relay took itself since the last call.
    pub(super) fn take_paths(&mut self) -> Vec<PathBuf> {
        std::mem::take(&mut self.paths)
    }

    /// Starts dropping `paths` on the XDND-aware plugin window under the pointer, as a drag
    /// from R; false when the relay is off for this window. How it ends: `take_offer_result`.
    pub(super) fn offer(&mut self, conn: &RustConnection, paths: Vec<PathBuf>) -> bool {
        let Some((_, relay)) = self.routed.as_mut() else {
            return false;
        };
        let Ok(pointer) = conn
            .query_pointer(self.root)
            .map_err(|e| e.to_string())
            .and_then(|c| c.reply().map_err(|e| e.to_string()))
        else {
            return false;
        };
        let point = (i32::from(pointer.root_x), i32::from(pointer.root_y));
        self.offered = paths.clone();
        let work = relay.offer(paths, point, self.started.elapsed());
        self.run(conn, work);
        true
    }

    /// The files of the last offer and whether the plugin took them, once it has ended.
    pub(super) fn take_offer_result(&mut self) -> Option<(Vec<PathBuf>, bool)> {
        self.offer_done.take()
    }

    fn end_offer(&mut self, accepted: bool) {
        self.offer_done = Some((std::mem::take(&mut self.offered), accepted));
    }

    /// Reads one event off the connection; true when it was R's (consumed here).
    pub(super) fn event(&mut self, conn: &RustConnection, event: &Event) -> bool {
        match event {
            Event::ClientMessage(ev) => {
                let Some((kind, data)) = message_parts(ev) else {
                    return false;
                };
                let w = self.routed.as_ref().map(|(w, _)| *w);
                if !relay_takes(ev.window, self.r, w, kind, &self.atoms.relay) {
                    let xdnd = parse_client_message(&self.atoms.relay, kind, data).is_some();
                    if xdnd && !self.logged_refused.contains(&kind) {
                        self.logged_refused.push(kind);
                        gui_debug!(
                            "xdnd: {} for window {:#x} not taken (relay {:#x}, routed {:?})",
                            message_name(&self.atoms.relay, kind),
                            ev.window,
                            self.r,
                            w
                        );
                    }
                    return false;
                }
                if kind == self.atoms.relay.enter {
                    self.logged_refused.clear();
                }
                if let Some(incoming) = parse_client_message(&self.atoms.relay, kind, data) {
                    self.feed(conn, incoming);
                }
                true
            }
            Event::SelectionNotify(ev) if ev.requestor == self.r => {
                self.selection_arrived(conn, ev.property);
                true
            }
            Event::SelectionRequest(ev) if ev.owner == self.r => {
                self.feed(
                    conn,
                    Incoming::SelectionRequest {
                        requestor: ev.requestor,
                        target: ev.target,
                        property: ev.property,
                        time: ev.time,
                    },
                );
                true
            }
            Event::Error(error) if self.routed.is_some() => {
                // Asynchronous (a send to a window that has just gone): noted, not fatal.
                gui_debug!("xdnd: X error event {error:?}");
                false
            }
            _ => false,
        }
    }

    /// Lets the relay check its deadlines.
    pub(super) fn tick(&mut self, conn: &RustConnection) {
        if self.is_active() {
            self.feed(conn, Incoming::Tick);
        }
    }

    fn feed(&mut self, conn: &RustConnection, incoming: Incoming) {
        self.log_incoming(&incoming);
        let Some((_, relay)) = self.routed.as_mut() else {
            return;
        };
        let work = relay.handle(incoming, self.started.elapsed());
        self.run(conn, work);
    }

    /// Carries out what the relay asked for, feeding each answer back in.
    fn run(&mut self, conn: &RustConnection, work: Vec<Outgoing>) {
        let mut work: VecDeque<Outgoing> = work.into();
        while let Some(out) = work.pop_front() {
            match self.execute(conn, out) {
                Ok(None) => {}
                Ok(Some(answer)) => {
                    self.log_incoming(&answer);
                    if let Some((_, relay)) = self.routed.as_mut() {
                        work.extend(relay.handle(answer, self.started.elapsed()));
                    }
                }
                Err(e) => {
                    self.fail(conn, &e);
                    return;
                }
            }
        }
        let _ = conn.flush();
    }

    /// Carries out one request or message; the answer to a request comes back for the relay.
    fn execute(
        &mut self,
        conn: &RustConnection,
        out: Outgoing,
    ) -> Result<Option<Incoming>, String> {
        match out {
            Outgoing::ClientMessage {
                to,
                message_type,
                data,
            } => {
                self.log_outgoing(to, message_type, data);
                conn.send_event(
                    false,
                    to,
                    EventMask::NO_EVENT,
                    outgoing_event(to, message_type, data),
                )
                .map_err(|e| format!("send_event to {to:#x}: {e}"))?;
                Ok(None)
            }
            Outgoing::SnapshotTree => {
                let nodes = self.snapshot(conn)?;
                let aware: Vec<String> = nodes
                    .iter()
                    .filter_map(|n| n.xdnd.map(|v| format!("{:#x} v{v}", n.id)))
                    .take(8)
                    .collect();
                gui_debug!(
                    "xdnd: tree of {:#x}: {} windows, {} XDND-aware [{}]",
                    self.companion,
                    nodes.len(),
                    nodes.iter().filter(|n| n.xdnd.is_some()).count(),
                    aware.join(", ")
                );
                self.log_windows(conn, &nodes);
                Ok(Some(Incoming::Tree(nodes)))
            }
            Outgoing::FetchTypeList { source } => {
                let reply = conn
                    .get_property(
                        false,
                        source,
                        self.atoms.type_list,
                        AtomEnum::ATOM,
                        0,
                        MAX_TYPES as u32,
                    )
                    .map_err(|e| e.to_string())?
                    .reply()
                    .map_err(|e| format!("XdndTypeList of {source:#x}: {e}"))?;
                let types = type_list_of(&reply)
                    .ok_or_else(|| format!("XdndTypeList of {source:#x} is not an ATOM list"))?;
                Ok(Some(Incoming::TypeList { source, types }))
            }
            Outgoing::SetTypeList { types } => {
                conn.change_property32(
                    PropMode::REPLACE,
                    self.r,
                    self.atoms.type_list,
                    AtomEnum::ATOM,
                    &types,
                )
                .map_err(|e| format!("XdndTypeList on R: {e}"))?;
                Ok(None)
            }
            Outgoing::ConvertSelection { time } => {
                gui_debug!("xdnd: the pointer was over the bar: converting XdndSelection");
                conn.convert_selection(
                    self.r,
                    self.atoms.selection,
                    self.atoms.relay.uri_list,
                    self.atoms.property,
                    time,
                )
                .map_err(|e| format!("convert_selection: {e}"))?;
                Ok(None)
            }
            Outgoing::DeliverPaths(paths) => {
                gui_debug!(
                    "xdnd: {} dropped path(s) queued for the window",
                    paths.len()
                );
                self.paths.extend(paths);
                Ok(None)
            }
            Outgoing::OwnSelection => {
                conn.set_selection_owner(self.r, self.atoms.selection, x11rb::CURRENT_TIME)
                    .map_err(|e| format!("set_selection_owner: {e}"))?;
                Ok(None)
            }
            Outgoing::AnswerSelection {
                requestor,
                target,
                property,
                time,
                bytes,
            } => {
                // An old client names no property: it means the target's own atom.
                let property = if property == 0 { target } else { property };
                let written = bytes.is_some_and(|bytes| {
                    conn.change_property8(PropMode::REPLACE, requestor, property, target, &bytes)
                        .is_ok()
                });
                let reply = SelectionNotifyEvent {
                    response_type: SELECTION_NOTIFY_EVENT,
                    sequence: 0,
                    time,
                    requestor,
                    selection: self.atoms.selection,
                    target,
                    property: if written { property } else { 0 },
                };
                conn.send_event(false, requestor, EventMask::NO_EVENT, reply)
                    .map_err(|e| format!("SelectionNotify to {requestor:#x}: {e}"))?;
                Ok(None)
            }
            Outgoing::OfferDone { accepted } => {
                gui_debug!("xdnd: offer ended, accepted: {accepted}");
                self.end_offer(accepted);
                Ok(None)
            }
        }
    }

    /// The companion's window tree, breadth first, [`MAX_DEPTH`] levels and [`MAX_NODES`]
    /// windows at most, each level's requests sent before the first reply. A window that
    /// vanishes mid-walk is left out; the companion itself failing is an error.
    fn snapshot(&self, conn: &RustConnection) -> Result<Vec<WindowNode>, String> {
        let mut nodes: Vec<WindowNode> = Vec::new();
        let mut level = vec![self.companion];
        for _ in 0..MAX_DEPTH {
            let trees: Vec<_> = level.iter().map(|&w| (w, conn.query_tree(w))).collect();
            let mut children: Vec<(u32, u32)> = Vec::new();
            for (parent, tree) in trees {
                match tree
                    .map_err(|e| e.to_string())
                    .and_then(|c| c.reply().map_err(|e| e.to_string()))
                {
                    Ok(tree) => children.extend(tree.children.into_iter().map(|c| (parent, c))),
                    Err(e) if parent == self.companion => {
                        return Err(format!("query_tree of the companion: {e}"));
                    }
                    Err(_) => {}
                }
            }
            children.truncate(MAX_NODES.saturating_sub(nodes.len()));
            if children.is_empty() {
                break;
            }
            let reads: Vec<_> = children
                .iter()
                .map(|&(parent, id)| {
                    (
                        parent,
                        id,
                        conn.get_property(false, id, self.atoms.aware, AtomEnum::ATOM, 0, 1),
                        conn.get_window_attributes(id),
                        conn.translate_coordinates(id, self.root, 0, 0),
                        conn.get_geometry(id),
                    )
                })
                .collect();
            level = Vec::new();
            for (parent, id, aware, attributes, origin, geometry) in reads {
                let read = || -> Result<WindowNode, x11rb::errors::ReplyError> {
                    let aware = aware?.reply()?;
                    let attributes = attributes?.reply()?;
                    let origin = origin?.reply()?;
                    let geometry = geometry?.reply()?;
                    Ok(WindowNode {
                        id,
                        parent,
                        rect_in_root: RootRect {
                            x: i32::from(origin.dst_x),
                            y: i32::from(origin.dst_y),
                            width: u32::from(geometry.width),
                            height: u32::from(geometry.height),
                        },
                        mapped: attributes.map_state != MapState::UNMAPPED,
                        xdnd: aware_version(&aware),
                    })
                };
                if let Ok(node) = read() {
                    level.push(id);
                    nodes.push(node);
                }
            }
            if nodes.len() >= MAX_NODES {
                break;
            }
        }
        Ok(nodes)
    }

    /// One line for the companion and one for each window of the tree (at most 40): geometry,
    /// mapped, `XdndAware` and `XdndProxy` as the server holds them. Read once per Enter, and
    /// only when the debug log is on; an unreadable window logs "unreadable".
    fn log_windows(&self, conn: &RustConnection, nodes: &[WindowNode]) {
        if !super::debug_enabled() {
            return;
        }
        let ids: Vec<u32> = std::iter::once(self.companion)
            .chain(nodes.iter().take(40).map(|n| n.id))
            .collect();
        let read = |id: u32, atom: u32| {
            conn.get_property(false, id, atom, AtomEnum::ANY, 0, 1)
                .map_err(|e| e.to_string())
        };
        let cookies: Vec<_> = ids
            .iter()
            .map(|&id| (read(id, self.atoms.aware), read(id, self.atoms.proxy)))
            .collect();
        let describe = |cookie: Result<_, String>| {
            cookie
                .and_then(
                    |c: x11rb::cookie::Cookie<'_, RustConnection, GetPropertyReply>| {
                        c.reply().map_err(|e| e.to_string())
                    },
                )
                .map_or_else(|_| "unreadable".to_string(), |r| describe_property(&r))
        };
        for (id, (aware, proxy)) in ids.iter().zip(cookies) {
            let (aware, proxy) = (describe(aware), describe(proxy));
            match nodes.iter().find(|n| n.id == *id) {
                Some(n) => gui_debug!(
                    "xdnd: window {id:#x} parent {:#x} {}x{}+{}+{} {} XdndAware {aware}, XdndProxy {proxy}",
                    n.parent,
                    n.rect_in_root.width,
                    n.rect_in_root.height,
                    n.rect_in_root.x,
                    n.rect_in_root.y,
                    if n.mapped { "mapped" } else { "unmapped" },
                ),
                None => gui_debug!(
                    "xdnd: companion {id:#x} XdndAware {aware}, XdndProxy {proxy}"
                ),
            }
        }
        if nodes.len() > 40 {
            gui_debug!("xdnd: {} more windows not listed", nodes.len() - 40);
        }
    }

    /// SelectionNotify for our `ConvertSelection`: reads the property the owner wrote (at most
    /// the cap), deletes it and hands the relay what it held.
    fn selection_arrived(&mut self, conn: &RustConnection, property: u32) {
        let selection = if property == u32::from(AtomEnum::NONE) {
            Ok(Selection::Refused)
        } else {
            let read = conn
                .get_property(
                    false,
                    self.r,
                    property,
                    AtomEnum::ANY,
                    0,
                    (MAX_URI_LIST_BYTES / 4) as u32,
                )
                .map_err(|e| e.to_string())
                .and_then(|cookie| cookie.reply().map_err(|e| e.to_string()));
            let _ = conn.delete_property(self.r, property);
            read.map(|reply| selection_of(reply, self.atoms.incr))
        };
        match selection {
            Ok(selection) => self.feed(conn, Incoming::Selection(selection)),
            Err(e) => self.fail(conn, &format!("reading the selection: {e}")),
        }
    }

    /// Turns the relay off for good: the proxy comes off W, so its drops are winit's again.
    fn fail(&mut self, conn: &RustConnection, error: &str) {
        gui_debug!(
            "xdnd: {error}; the relay is off for companion {:#x}",
            self.companion
        );
        self.failed = true;
        if !self.offered.is_empty() {
            self.end_offer(false);
        }
        if let Some((w, _)) = self.routed.take() {
            let _ = conn.delete_property(w, self.atoms.proxy);
        }
        let _ = conn.flush();
    }

    fn log_incoming(&mut self, incoming: &Incoming) {
        match incoming {
            Incoming::Enter(e) => {
                self.logged_to = [None; 2];
                self.forwarding = None;
                self.decision_logged = false;
                self.accepted_status_relayed = false;
                self.logged_status.clear();
                gui_debug!(
                    "xdnd: XdndEnter from {:#x} (v{}, more types: {}, types {:?})",
                    e.source,
                    e.version,
                    e.more_types,
                    e.types
                );
            }
            Incoming::Leave { source } => {
                self.logged_to = [None; 2];
                gui_debug!("xdnd: XdndLeave from {source:#x}");
                if self.forwarding.is_some() && !self.accepted_status_relayed {
                    gui_debug!("xdnd: source sent Leave: no accepting Status reached it");
                }
            }
            Incoming::Drop { source, time } => {
                gui_debug!("xdnd: XdndDrop from {source:#x} at {time}");
                match self.forwarding {
                    Some(t) => gui_debug!("xdnd: drop decision: forwarded to {t:#x}"),
                    None => gui_debug!(
                        "xdnd: drop decision: no XDND-aware window under the pointer: the relay takes the drop itself"
                    ),
                }
            }
            Incoming::Finished(f) => {
                gui_debug!(
                    "xdnd: XdndFinished from {:#x}, accepted: {}",
                    f.target,
                    f.accepted
                );
            }
            Incoming::TypeList { source, types } => {
                gui_debug!("xdnd: {} types on {source:#x}", types.len());
            }
            Incoming::Selection(selection) => match selection {
                Selection::Bytes(bytes) => gui_debug!("xdnd: selection of {} bytes", bytes.len()),
                Selection::Incr => gui_debug!("xdnd: selection is INCR: refused"),
                Selection::Refused => gui_debug!("xdnd: selection refused or empty"),
            },
            Incoming::Status(s) => {
                if !self.logged_status.contains(&s.target) {
                    self.logged_status.push(s.target);
                    let action = if s.action == self.atoms.relay.action_copy {
                        "XdndActionCopy".to_string()
                    } else {
                        format!("atom {}", s.action)
                    };
                    gui_debug!(
                        "xdnd: XdndStatus from {:#x}: accept {}, action {action}",
                        s.target,
                        s.flags & 1
                    );
                }
            }
            Incoming::Position(_)
            | Incoming::Tree(_)
            | Incoming::Tick
            | Incoming::SelectionRequest { .. } => {}
        }
    }

    fn log_outgoing(&mut self, to: u32, message_type: u32, data: [u32; 5]) {
        let atoms = &self.atoms.relay;
        let name = message_name(atoms, message_type);
        let noisy = if message_type == atoms.position {
            Some(0)
        } else if message_type == atoms.status {
            Some(1)
        } else {
            None
        };
        if message_type == atoms.enter {
            self.forwarding = Some(to);
            self.accepted_status_relayed = false;
            gui_debug!("xdnd: enter decision: target {to:#x} picked");
        } else if message_type == atoms.leave {
            self.forwarding = None;
            self.decision_logged = false;
        } else if message_type == atoms.status {
            if self.forwarding.is_none() && !self.decision_logged {
                self.decision_logged = true;
                gui_debug!(
                    "xdnd: enter decision: no XDND-aware window under the pointer: the relay takes the drag itself"
                );
            }
            if self.forwarding.is_some() && data[1] & 1 == 1 {
                self.accepted_status_relayed = true;
            }
        }
        if let Some(slot) = noisy {
            if self.logged_to[slot] == Some(to) {
                return;
            }
            self.logged_to[slot] = Some(to);
        }
        gui_debug!("xdnd: {name} to {to:#x} {data:x?}");
    }
}
