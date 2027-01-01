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
    parse_client_message, Atoms, Incoming, Outgoing, Relay, RootRect, Selection, SelectionRequest,
    WindowNode, MAX_DEPTH, MAX_NODES, MAX_URI_LIST_BYTES, XDND_VERSION,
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
    /// The Positions and Statuses (type, window) already logged in this drag: they repeat on
    /// every pointer move.
    logged: Vec<(u32, u32)>,
    /// The file of the offer in flight, and how the last one ended, until `take_offer_result`.
    offered: Option<PathBuf>,
    offer_done: Option<(PathBuf, bool)>,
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
        // The atoms name the message types in the lines below.
        gui_debug!(
            "xdnd: relay window {r:#x} created for companion {companion:#x}, {:x?}",
            atoms.relay
        );
        Ok(Self {
            r,
            root,
            companion,
            atoms,
            routed: None,
            failed: false,
            paths: Vec::new(),
            started: Instant::now(),
            logged: Vec::new(),
            offered: None,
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

    /// Starts dropping `path` on the XDND-aware plugin window under the pointer, as a drag
    /// from R; false when the relay is off for this window. How it ends: `take_offer_result`.
    pub(super) fn offer(&mut self, conn: &RustConnection, path: PathBuf) -> bool {
        if self.is_active() || self.routed.is_none() {
            return false;
        }
        let pointer = conn
            .query_pointer(self.root)
            .ok()
            .and_then(|c| c.reply().ok());
        let owned = conn.set_selection_owner(self.r, self.atoms.selection, x11rb::CURRENT_TIME);
        let (Some(pointer), true) = (pointer, owned.is_ok()) else {
            return false;
        };
        let point = (i32::from(pointer.root_x), i32::from(pointer.root_y));
        self.offered = Some(path.clone());
        self.feed(conn, Incoming::Offer { path, point });
        true
    }

    /// The file of the last offer and whether the plugin took it, once it has ended.
    pub(super) fn take_offer_result(&mut self) -> Option<(PathBuf, bool)> {
        self.offer_done.take()
    }

    fn end_offer(&mut self, accepted: bool) {
        self.offer_done = self.offered.take().map(|path| (path, accepted));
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
                    return false;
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
                let request = SelectionRequest {
                    requestor: ev.requestor,
                    target: ev.target,
                    property: ev.property,
                    time: ev.time,
                };
                self.feed(conn, Incoming::SelectionRequest(request));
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
        if self.routed.is_none() {
            return;
        }
        let mut work: VecDeque<Outgoing> = self.handle(incoming).into();
        while let Some(out) = work.pop_front() {
            match self.execute(conn, out) {
                Ok(None) => {}
                Ok(Some(answer)) => work.extend(self.handle(answer)),
                Err(e) => {
                    self.fail(conn, &e);
                    return;
                }
            }
        }
        let _ = conn.flush();
    }

    /// Hands the relay one message, printed for the debug log.
    fn handle(&mut self, incoming: Incoming) -> Vec<Outgoing> {
        let atoms = self.atoms.relay;
        let quiet = match &incoming {
            Incoming::Tick => true,
            Incoming::Enter(_) | Incoming::Offer { .. } => {
                self.logged.clear();
                false
            }
            Incoming::Position(p) => self.repeated(atoms.position, p.source),
            Incoming::Status(s) => self.repeated(atoms.status, s.target),
            _ => false,
        };
        // Dropped paths and selection bytes stay out: stderr is copied into the app's log file.
        match &incoming {
            _ if quiet => {}
            Incoming::Offer { point, .. } => gui_debug!("xdnd: got Offer of 1 path at {point:?}"),
            Incoming::Selection(Selection::Bytes(b)) => {
                gui_debug!("xdnd: got Selection of {} bytes", b.len())
            }
            _ => gui_debug!("xdnd: got {incoming:x?}"),
        }
        match self.routed.as_mut() {
            Some((_, relay)) => relay.handle(incoming, self.started.elapsed()),
            None => Vec::new(),
        }
    }

    /// Whether this is a Position or Status already logged for `window` in this drag.
    fn repeated(&mut self, message_type: u32, window: u32) -> bool {
        let atoms = &self.atoms.relay;
        if message_type != atoms.position && message_type != atoms.status {
            return false;
        }
        let seen = self.logged.contains(&(message_type, window));
        if !seen {
            self.logged.push((message_type, window));
        }
        seen
    }

    /// Carries out one request or message; the answer to a request comes back for the relay.
    fn execute(
        &mut self,
        conn: &RustConnection,
        out: Outgoing,
    ) -> Result<Option<Incoming>, String> {
        let quiet = match &out {
            Outgoing::ClientMessage {
                to, message_type, ..
            } => self.repeated(*message_type, *to),
            _ => false,
        };
        match &out {
            _ if quiet => {}
            Outgoing::DeliverPaths(p) => gui_debug!("xdnd: do DeliverPaths, {}", p.len()),
            Outgoing::AnswerSelection { request, bytes } => gui_debug!(
                "xdnd: do AnswerSelection {request:x?} of {:?} bytes",
                bytes.as_ref().map(Vec::len)
            ),
            _ => gui_debug!("xdnd: do {out:x?}"),
        }
        match out {
            Outgoing::ClientMessage {
                to,
                message_type,
                data,
            } => {
                conn.send_event(
                    false,
                    to,
                    EventMask::NO_EVENT,
                    outgoing_event(to, message_type, data),
                )
                .map_err(|e| format!("send_event to {to:#x}: {e}"))?;
                Ok(None)
            }
            Outgoing::SnapshotTree => Ok(Some(Incoming::Tree(self.snapshot(conn)?))),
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
                self.paths.extend(paths);
                Ok(None)
            }
            Outgoing::AnswerSelection { request, bytes } => {
                let SelectionRequest {
                    requestor,
                    target,
                    property,
                    time,
                } = request;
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
        self.end_offer(false);
        if let Some((w, _)) = self.routed.take() {
            let _ = conn.delete_property(w, self.atoms.proxy);
        }
        let _ = conn.flush();
    }
}
