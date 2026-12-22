//! The pure half of the XDND relay that lets a file dropped on a docked plugin window reach
//! the plugin (`plans/20261117.PluginFileDrops.md`, section 2): plain data in, plain data out,
//! no X connection. The I/O layer in `EmbeddedPluginGui` turns every ClientMessage and
//! SelectionNotify the relay window R receives into an [`Incoming`], calls [`Relay::handle`] and
//! carries out each [`Outgoing`] it gets back; an answer to a request (`SnapshotTree`,
//! `FetchTypeList`, `ConvertSelection`) is fed in before the next message from the source.
//!
//! The roles: S is the drag source, W the wrapper's window (the one S sees as the drop target:
//! every reply to S names W), R the relay's own window (what a plugin's window sees as the
//! source), T the plugin window under the pointer. Atoms are interned by the I/O layer and
//! passed in as [`Atoms`].

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The XDND protocol version spoken to either side at most.
pub(crate) const XDND_VERSION: u32 = 5;
/// How deep a plugin's window tree is followed, and how many windows of it are read.
pub(crate) const MAX_DEPTH: usize = 6;
pub(crate) const MAX_NODES: usize = 256;
/// The largest `text/uri-list` taken as a selection, and the most paths taken from one.
pub(crate) const MAX_URI_LIST_BYTES: usize = 1 << 20;
pub(crate) const MAX_PATHS: usize = 256;
/// How long a plugin may take to answer a drop (or a selection to arrive) before S is told no.
pub(crate) const FINISHED_TIMEOUT: Duration = Duration::from_secs(5);

/// XDND's "no action" atom.
const NONE_ATOM: u32 = 0;

/// The interned atoms the relay reads and writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Atoms {
    pub enter: u32,
    pub position: u32,
    pub status: u32,
    pub leave: u32,
    pub drop: u32,
    pub finished: u32,
    pub action_copy: u32,
    pub uri_list: u32,
}

/// A rectangle in root-window coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RootRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl RootRect {
    fn contains(&self, (x, y): (i32, i32)) -> bool {
        let (px, py) = (i64::from(x), i64::from(y));
        px >= i64::from(self.x)
            && py >= i64::from(self.y)
            && px < i64::from(self.x) + i64::from(self.width)
            && py < i64::from(self.y) + i64::from(self.height)
    }
}

/// One window of the companion's subtree, as the I/O layer read it at the start of a drag.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WindowNode {
    pub id: u32,
    /// The parent's id; a parent that is not in the snapshot (the companion) makes this a top.
    pub parent: u32,
    pub rect_in_root: RootRect,
    pub mapped: bool,
    /// The window's `XdndAware` version, when it has the property.
    pub xdnd: Option<u32>,
}

/// The outermost mapped XDND-aware window of `nodes` that contains `root_point` (Qt's rule, and
/// the version it speaks); of two overlapping siblings the later one, which the server stacks
/// above. A window is skipped when it, or a parent of it, is unmapped, and so is one whose
/// parent chain is cyclic or deeper than [`MAX_DEPTH`]; only the first [`MAX_NODES`] are read.
pub(crate) fn pick_target(nodes: &[WindowNode], root_point: (i32, i32)) -> Option<(u32, u32)> {
    let nodes = &nodes[..nodes.len().min(MAX_NODES)];
    let mut best: Option<(usize, u32, u32)> = None;
    for node in nodes {
        let Some(version) = node.xdnd else { continue };
        if !node.rect_in_root.contains(root_point) {
            continue;
        }
        let Some(depth) = visible_depth(nodes, node) else {
            continue;
        };
        if best.is_none_or(|(d, _, _)| depth <= d) {
            best = Some((depth, node.id, version));
        }
    }
    best.map(|(_, id, version)| (id, version))
}

/// How many windows of `nodes` sit between `node` and the companion, counting `node` as 1;
/// `None` when it, or one above it, is unmapped, or the chain is cyclic or too deep.
fn visible_depth(nodes: &[WindowNode], node: &WindowNode) -> Option<usize> {
    let mut current = node;
    let mut depth = 1;
    loop {
        if !current.mapped {
            return None;
        }
        match nodes.iter().find(|n| n.id == current.parent) {
            None => return Some(depth),
            Some(parent) => {
                depth += 1;
                if depth > MAX_DEPTH {
                    return None;
                }
                current = parent;
            }
        }
    }
}

/// What the source S sends R (Enter, Position, Leave, Drop), what a plugin window T sends back
/// (Status, Finished), and what the I/O layer answers a request with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Incoming {
    Enter(Enter),
    Position(Position),
    Leave {
        source: u32,
    },
    Drop {
        source: u32,
        time: u32,
    },
    Status(Status),
    Finished(Finished),
    /// The answer to [`Outgoing::FetchTypeList`]: the source's whole `XdndTypeList`.
    TypeList {
        source: u32,
        types: Vec<u32>,
    },
    /// The answer to [`Outgoing::SnapshotTree`].
    Tree(Vec<WindowNode>),
    /// The answer to [`Outgoing::ConvertSelection`].
    Selection(Selection),
    /// A timer tick: the relay checks its deadlines against `now`.
    Tick,
    /// Start dropping `path` on the XDND-aware plugin window under `point` (root coordinates),
    /// R as the source, owning `XdndSelection`. Ends in one [`Outgoing::OfferDone`]; one at a
    /// time, none during a drag.
    Offer {
        path: PathBuf,
        point: (i32, i32),
    },
    /// A plugin window asks R, the owner of `XdndSelection`, for the offered file.
    SelectionRequest(SelectionRequest),
}

/// A `SelectionRequest` event, and what an [`Outgoing::AnswerSelection`] answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SelectionRequest {
    pub requestor: u32,
    pub target: u32,
    pub property: u32,
    pub time: u32,
}

/// `XdndEnter`: `[S, version << 24 | more_types, t1, t2, t3]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Enter {
    pub source: u32,
    pub version: u32,
    /// More than three types are on offer: the full list is `XdndTypeList` on S.
    pub more_types: bool,
    pub types: [u32; 3],
}

/// `XdndPosition`: `[S, 0, x << 16 | y, time, action]`, the position in root coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Position {
    pub source: u32,
    pub xy: u32,
    pub time: u32,
    pub action: u32,
}

impl Position {
    fn point(&self) -> (i32, i32) {
        ((self.xy >> 16) as i32, (self.xy & 0xffff) as i32)
    }
}

/// `XdndStatus`: `[T, flags, rect, rect, action]`; bit 0 of the flags is "will accept".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Status {
    pub target: u32,
    pub flags: u32,
    pub action: u32,
}

/// `XdndFinished`: `[T, accepted, action]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Finished {
    pub target: u32,
    pub accepted: bool,
    pub action: u32,
}

/// The reply to the relay's own `ConvertSelection`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Selection {
    /// The property's bytes (the I/O layer reads at most a little over the cap).
    Bytes(Vec<u8>),
    /// The property's type is `INCR`: a chunked transfer, which the relay does not take.
    Incr,
    /// The owner refused or the property is gone.
    Refused,
}

/// What the I/O layer must do; nothing else.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Outgoing {
    /// Send a 32-bit ClientMessage of `message_type` with `data` to window `to`.
    ClientMessage {
        to: u32,
        message_type: u32,
        data: [u32; 5],
    },
    /// Read the companion's window tree and answer with [`Incoming::Tree`].
    SnapshotTree,
    /// Read `XdndTypeList` on `source` and answer with [`Incoming::TypeList`].
    FetchTypeList { source: u32 },
    /// Write `XdndTypeList` on R, for a plugin window to read.
    SetTypeList { types: Vec<u32> },
    /// `convert_selection(R, XdndSelection, text/uri-list, ..., time)`; the answer is
    /// [`Incoming::Selection`].
    ConvertSelection { time: u32 },
    /// The files a drop handled by the relay itself brought.
    DeliverPaths(Vec<PathBuf>),
    /// Answer a [`Incoming::SelectionRequest`]: write `bytes` as its property, or refuse with
    /// `None`.
    AnswerSelection {
        request: SelectionRequest,
        bytes: Option<Vec<u8>>,
    },
    /// An offer ended: the plugin took the files (`accepted`) or did not.
    OfferDone { accepted: bool },
}

/// Reads a ClientMessage of type `message_type` with 32-bit `data` as what R was sent, or
/// `None` when it is not an XDND message the relay takes.
pub(crate) fn parse_client_message(
    atoms: &Atoms,
    message_type: u32,
    data: [u32; 5],
) -> Option<Incoming> {
    let [from, d1, d2, d3, d4] = data;
    Some(if message_type == atoms.enter {
        Incoming::Enter(Enter {
            source: from,
            version: d1 >> 24,
            more_types: d1 & 1 != 0,
            types: [d2, d3, d4],
        })
    } else if message_type == atoms.position {
        Incoming::Position(Position {
            source: from,
            xy: d2,
            time: d3,
            action: d4,
        })
    } else if message_type == atoms.leave {
        Incoming::Leave { source: from }
    } else if message_type == atoms.drop {
        Incoming::Drop {
            source: from,
            time: d2,
        }
    } else if message_type == atoms.status {
        Incoming::Status(Status {
            target: from,
            flags: d1,
            action: d4,
        })
    } else if message_type == atoms.finished {
        Incoming::Finished(Finished {
            target: from,
            accepted: d1 & 1 != 0,
            action: d2,
        })
    } else {
        return None;
    })
}

/// `XdndEnter` data as sent to a plugin window, with `from` as its source window.
fn enter_data(from: u32, version: u32, more_types: bool, types: [u32; 3]) -> [u32; 5] {
    [
        from,
        version << 24 | u32::from(more_types),
        types[0],
        types[1],
        types[2],
    ]
}

/// What the relay forwards for a Position: the source's own position, time and action.
fn position_data(from: u32, p: &Position) -> [u32; 5] {
    [from, 0, p.xy, p.time, p.action]
}

/// A Status as S must see it: from W, always "send position events", accept as T says.
fn status_for_source(w: u32, flags: u32, action: u32) -> [u32; 5] {
    [w, (flags & 1) | 2, 0, 0, action]
}

/// Where a drag stands once the pointer has been over R.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Phase {
    /// Pointer moving over the wrapper.
    Over,
    /// Drop forwarded to T; waiting for its Finished until the deadline.
    ForwardedDrop { deadline: Duration },
    /// Drop taken by the relay; waiting for the selection until the deadline.
    AwaitingSelection { deadline: Duration },
}

/// Files of our own (an in-app Browser drag) being dropped on a plugin window, R as the source.
#[derive(Clone, Debug)]
struct Offer {
    path: PathBuf,
    /// Where the pointer was, in root coordinates.
    point: (i32, i32),
    /// The plugin window; it answers with a Status, then (once `dropped`) a Finished.
    target: Option<u32>,
    dropped: bool,
    /// The version T speaks: below 5 its Finished leaves the accepted word 0 (JUCE does).
    version: u32,
    deadline: Duration,
}

#[derive(Clone, Debug)]
struct Drag {
    source: u32,
    /// min(the source's version, 5): the version the whole drag speaks.
    version: u32,
    types: Vec<u32>,
    nodes: Vec<WindowNode>,
    /// The plugin window the drag is forwarded to, and its version, once entered.
    target: Option<(u32, u32)>,
    phase: Phase,
}

/// The relay's state machine for one wrapper.
pub(crate) struct Relay {
    w: u32,
    r: u32,
    atoms: Atoms,
    drag: Option<Drag>,
    offer: Option<Offer>,
}

impl Relay {
    /// `w` is the wrapper's window id (what S is told is the target), `r` the relay window.
    pub(crate) fn new(w: u32, r: u32, atoms: Atoms) -> Self {
        Self {
            w,
            r,
            atoms,
            drag: None,
            offer: None,
        }
    }

    /// Whether a drag or an offer is in progress (the I/O layer keeps its timer running).
    pub(crate) fn is_active(&self) -> bool {
        self.drag.is_some() || self.offer.is_some()
    }

    fn offer(&mut self, path: PathBuf, point: (i32, i32), now: Duration, out: &mut Vec<Outgoing>) {
        if self.is_active() {
            out.push(Outgoing::OfferDone { accepted: false });
            return;
        }
        let deadline = now + FINISHED_TIMEOUT;
        self.offer = Some(Offer {
            path,
            point,
            target: None,
            dropped: false,
            version: XDND_VERSION,
            deadline,
        });
        out.push(Outgoing::SnapshotTree);
    }

    /// The offer's reaction to a message; `None` when it is not one the offer is waiting for.
    fn offer_step(&mut self, incoming: &Incoming, out: &mut Vec<Outgoing>) -> Option<()> {
        let atoms = self.atoms;
        let r = self.r;
        let offer = self.offer.as_mut()?;
        let message = |to, message_type, data| Outgoing::ClientMessage {
            to,
            message_type,
            data,
        };
        match incoming {
            Incoming::Tree(nodes) if offer.target.is_none() => {
                let Some((window, version)) = pick_target(nodes, offer.point) else {
                    self.end_offer(false, out);
                    return Some(());
                };
                offer.target = Some(window);
                offer.version = version.min(XDND_VERSION);
                let (x, y) = offer.point;
                let types = [atoms.uri_list, NONE_ATOM, NONE_ATOM];
                let enter = enter_data(r, version.min(XDND_VERSION), false, types);
                out.push(message(window, atoms.enter, enter));
                let xy = (x as u32) << 16 | (y as u32 & 0xffff);
                let data = [r, 0, xy, 0, atoms.action_copy];
                out.push(message(window, atoms.position, data));
            }
            Incoming::Status(s) if offer.target == Some(s.target) && !offer.dropped => {
                if s.flags & 1 == 0 {
                    self.end_offer(false, out);
                } else {
                    offer.dropped = true;
                    out.push(message(s.target, atoms.drop, [r, 0, 0, 0, 0]));
                }
            }
            Incoming::Finished(f) if offer.target == Some(f.target) && offer.dropped => {
                // T's Status already accepted; only version 5 reports it again.
                let accepted = f.accepted || offer.version < XDND_VERSION;
                self.end_offer(accepted, out);
            }
            Incoming::SelectionRequest(request) => out.push(Outgoing::AnswerSelection {
                request: *request,
                bytes: (request.target == atoms.uri_list).then(|| uri_list(&offer.path)),
            }),
            _ => return None,
        }
        Some(())
    }

    /// Ends the offer: a Leave to the plugin window that has not been dropped on, then the result.
    fn end_offer(&mut self, accepted: bool, out: &mut Vec<Outgoing>) {
        if let Some(offer) = self.offer.take() {
            if let (Some(to), false) = (offer.target, offer.dropped) {
                out.push(Outgoing::ClientMessage {
                    to,
                    message_type: self.atoms.leave,
                    data: [self.r, 0, 0, 0, 0],
                });
            }
            out.push(Outgoing::OfferDone { accepted });
        }
    }

    /// The relay's reaction to one message at time `now` (monotonic).
    pub(crate) fn handle(&mut self, incoming: Incoming, now: Duration) -> Vec<Outgoing> {
        let mut out = Vec::new();
        if self.offer_step(&incoming, &mut out).is_some() {
            return out;
        }
        match incoming {
            Incoming::Enter(enter) => self.enter(enter, &mut out),
            Incoming::Position(p) => self.position(p, &mut out),
            Incoming::Leave { source } => self.leave(source, &mut out),
            Incoming::Drop { source, time } => self.drop_on(source, time, now, &mut out),
            Incoming::Status(status) => self.status(status, &mut out),
            Incoming::Finished(finished) => self.finished(finished, &mut out),
            Incoming::TypeList { source, types } => {
                if let Some(drag) = self.drag.as_mut().filter(|d| d.source == source) {
                    drag.types = types;
                }
            }
            Incoming::Tree(nodes) => {
                if let Some(drag) = self.drag.as_mut() {
                    drag.nodes = nodes;
                }
            }
            Incoming::Selection(selection) => self.selection(selection, &mut out),
            Incoming::Tick => self.tick(now, &mut out),
            Incoming::Offer { path, point } => self.offer(path, point, now, &mut out),
            // No offer is waiting for it any more: refuse cleanly.
            Incoming::SelectionRequest(request) => out.push(Outgoing::AnswerSelection {
                request,
                bytes: None,
            }),
        }
        out
    }

    fn enter(&mut self, enter: Enter, out: &mut Vec<Outgoing>) {
        // A new drag, from whoever: the old one is over.
        self.reset(out);
        self.drag = Some(Drag {
            source: enter.source,
            version: enter.version.min(XDND_VERSION),
            types: enter
                .types
                .into_iter()
                .filter(|t| *t != NONE_ATOM)
                .collect(),
            nodes: Vec::new(),
            target: None,
            phase: Phase::Over,
        });
        if enter.more_types {
            out.push(Outgoing::FetchTypeList {
                source: enter.source,
            });
        }
        out.push(Outgoing::SnapshotTree);
    }

    fn position(&mut self, p: Position, out: &mut Vec<Outgoing>) {
        let Some(drag) = self.drag.as_mut().filter(|d| d.source == p.source) else {
            return;
        };
        if drag.phase != Phase::Over {
            return;
        }
        let picked = pick_target(&drag.nodes, p.point());
        let current = drag.target.map(|(window, _)| window);
        if picked.map(|(window, _)| window) != current {
            if let Some((old, _)) = drag.target.take() {
                out.push(Outgoing::ClientMessage {
                    to: old,
                    message_type: self.atoms.leave,
                    data: [self.r, 0, 0, 0, 0],
                });
            }
            if let Some((window, version)) = picked {
                drag.target = Some((window, version));
                let spoken = drag.version.min(version).min(XDND_VERSION);
                let more = drag.types.len() > 3;
                if more {
                    out.push(Outgoing::SetTypeList {
                        types: drag.types.clone(),
                    });
                }
                let mut inline = [NONE_ATOM; 3];
                for (slot, t) in inline.iter_mut().zip(&drag.types) {
                    *slot = *t;
                }
                out.push(Outgoing::ClientMessage {
                    to: window,
                    message_type: self.atoms.enter,
                    data: enter_data(self.r, spoken, more, inline),
                });
            }
        }
        match drag.target {
            Some((window, _)) => out.push(Outgoing::ClientMessage {
                to: window,
                message_type: self.atoms.position,
                data: position_data(self.r, &p),
            }),
            None => {
                // The relay is the target: it takes a file list and nothing else.
                let accepts = drag.types.contains(&self.atoms.uri_list);
                out.push(Outgoing::ClientMessage {
                    to: drag.source,
                    message_type: self.atoms.status,
                    data: [
                        self.w,
                        if accepts { 3 } else { 2 },
                        0,
                        0,
                        self.atoms.action_copy,
                    ],
                });
            }
        }
    }

    fn leave(&mut self, source: u32, out: &mut Vec<Outgoing>) {
        if self.drag.as_ref().is_some_and(|d| d.source == source) {
            self.reset(out);
        }
    }

    fn drop_on(&mut self, source: u32, time: u32, now: Duration, out: &mut Vec<Outgoing>) {
        let Some(drag) = self.drag.as_mut().filter(|d| d.source == source) else {
            return;
        };
        if drag.phase != Phase::Over {
            return;
        }
        let deadline = now + FINISHED_TIMEOUT;
        if let Some((window, _)) = drag.target {
            drag.phase = Phase::ForwardedDrop { deadline };
            out.push(Outgoing::ClientMessage {
                to: window,
                message_type: self.atoms.drop,
                data: [self.r, 0, time, 0, 0],
            });
        } else if drag.types.contains(&self.atoms.uri_list) {
            drag.phase = Phase::AwaitingSelection { deadline };
            out.push(Outgoing::ConvertSelection { time });
        } else {
            self.finish_for_source(false, out);
        }
    }

    fn status(&mut self, status: Status, out: &mut Vec<Outgoing>) {
        let Some(drag) = self.drag.as_ref() else {
            return;
        };
        if drag.phase != Phase::Over || drag.target.map(|(w, _)| w) != Some(status.target) {
            return;
        }
        out.push(Outgoing::ClientMessage {
            to: drag.source,
            message_type: self.atoms.status,
            data: status_for_source(self.w, status.flags, status.action),
        });
    }

    fn finished(&mut self, finished: Finished, out: &mut Vec<Outgoing>) {
        let Some(drag) = self.drag.as_ref() else {
            return;
        };
        let forwarded = matches!(drag.phase, Phase::ForwardedDrop { .. });
        if !forwarded || drag.target.map(|(w, _)| w) != Some(finished.target) {
            return;
        }
        self.send_finished(finished.accepted, finished.action, out);
    }

    fn selection(&mut self, selection: Selection, out: &mut Vec<Outgoing>) {
        let waiting = self
            .drag
            .as_ref()
            .is_some_and(|d| matches!(d.phase, Phase::AwaitingSelection { .. }));
        if !waiting {
            return;
        }
        let paths = match selection {
            Selection::Bytes(bytes) if bytes.len() <= MAX_URI_LIST_BYTES => parse_uri_list(&bytes),
            _ => Vec::new(),
        };
        if paths.is_empty() {
            self.finish_for_source(false, out);
        } else {
            out.push(Outgoing::DeliverPaths(paths));
            self.finish_for_source(true, out);
        }
    }

    fn tick(&mut self, now: Duration, out: &mut Vec<Outgoing>) {
        if self.offer.as_ref().is_some_and(|o| now >= o.deadline) {
            self.end_offer(false, out);
        }
        let expired = self.drag.as_ref().is_some_and(|d| match d.phase {
            Phase::ForwardedDrop { deadline } | Phase::AwaitingSelection { deadline } => {
                now >= deadline
            }
            Phase::Over => false,
        });
        if expired {
            self.finish_for_source(false, out);
        }
    }

    /// Finished to S for a drop the relay itself handled (or gave up on), then reset.
    fn finish_for_source(&mut self, accepted: bool, out: &mut Vec<Outgoing>) {
        let action = if accepted {
            self.atoms.action_copy
        } else {
            NONE_ATOM
        };
        self.send_finished(accepted, action, out);
    }

    fn send_finished(&mut self, accepted: bool, action: u32, out: &mut Vec<Outgoing>) {
        if let Some(drag) = self.drag.take() {
            out.push(Outgoing::ClientMessage {
                to: drag.source,
                message_type: self.atoms.finished,
                data: [self.w, u32::from(accepted), action, 0, 0],
            });
        }
    }

    /// Ends the drag in progress: a Leave to the plugin window it was forwarded to, if any.
    fn reset(&mut self, out: &mut Vec<Outgoing>) {
        if let Some(drag) = self.drag.take() {
            if let (Some((window, _)), Phase::Over) = (drag.target, &drag.phase) {
                out.push(Outgoing::ClientMessage {
                    to: window,
                    message_type: self.atoms.leave,
                    data: [self.r, 0, 0, 0, 0],
                });
            }
        }
    }
}

/// The local files a `text/uri-list` names, in order: `file://` URIs with no host or
/// `localhost`, percent-decoded (a line with a bad escape is skipped), `#` comment lines and
/// empty lines skipped, CRLF or LF line ends, the path's bytes kept as they are (not always
/// UTF-8). A path that is not absolute or holds a NUL is dropped; at most [`MAX_PATHS`].
pub(crate) fn parse_uri_list(bytes: &[u8]) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for line in bytes.split(|b| *b == b'\n') {
        if paths.len() >= MAX_PATHS {
            break;
        }
        let line = line.trim_ascii();
        if line.is_empty() || line[0] == b'#' {
            continue;
        }
        if let Some(path) = file_uri_path(line) {
            paths.push(PathBuf::from(OsString::from_vec(path)));
        }
    }
    paths
}

/// The `text/uri-list` naming `path`: every byte but a path-safe ASCII one percent-encoded.
fn uri_list(path: &Path) -> Vec<u8> {
    let mut out = b"file://".to_vec();
    for &b in path.as_os_str().as_encoded_bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
            out.push(b);
        } else {
            out.extend_from_slice(format!("%{b:02X}").as_bytes());
        }
    }
    out.extend_from_slice(b"\r\n");
    out
}

fn file_uri_path(uri: &[u8]) -> Option<Vec<u8>> {
    const SCHEME: &[u8] = b"file://";
    if uri.len() < SCHEME.len() || !uri[..SCHEME.len()].eq_ignore_ascii_case(SCHEME) {
        return None;
    }
    let rest = &uri[SCHEME.len()..];
    let slash = rest.iter().position(|b| *b == b'/')?;
    let (host, encoded) = rest.split_at(slash);
    if !host.is_empty() && !host.eq_ignore_ascii_case(b"localhost") {
        return None;
    }
    let path = percent_decode(encoded)?;
    (path.first() == Some(&b'/') && !path.contains(&0)).then_some(path)
}

fn percent_decode(encoded: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(encoded.len());
    let mut i = 0;
    while i < encoded.len() {
        if encoded[i] == b'%' {
            let hex = encoded.get(i + 1..i + 3)?;
            let digit = |b: u8| (b as char).to_digit(16);
            out.push((digit(hex[0])? * 16 + digit(hex[1])?) as u8);
            i += 3;
        } else {
            out.push(encoded[i]);
            i += 1;
        }
    }
    Some(out)
}
