//! One open JACK client: its name rule, the open decision and the plain reads.

use std::ffi::{c_char, c_int, c_ulong, CStr, CString};

use super::api::{
    self, JackApi, JackClient, JackPort, AUDIO_PORT_TYPE, JACK_NAME_NOT_UNIQUE,
    JACK_NO_START_SERVER, JACK_USE_EXACT_NAME,
};

/// Who is opening the client; decides its name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientKind {
    /// The running app's stream.
    App,
    /// The smoke run, which may coexist with a running app.
    Smoke,
    /// A short-lived open to list the server or test the path.
    Probe,
}

impl ClientKind {
    /// The kind for the process: the smoke run is named apart so it never collides with a
    /// running app.
    pub fn for_process() -> Self {
        if crate::app_smoke::requested() {
            Self::Smoke
        } else {
            Self::App
        }
    }
}

/// The client name and whether the server must use exactly that name.
pub fn client_name(kind: ClientKind) -> (&'static str, bool) {
    match kind {
        ClientKind::App => ("Slimphonic", true),
        ClientKind::Smoke => ("Slimphonic Smoke", false),
        ClientKind::Probe => ("Slimphonic Probe", false),
    }
}

/// One open attempt: the handle (if any) and the status bits.
type OpenAttempt<T> = (Option<T>, c_int);

/// The open decision, apart from the library: `open(name, options)` returns the handle (if
/// any) and the status bits. An exact-name open that fails with `JackNameNotUnique` retries
/// once without exact naming; the flag says it did.
pub fn open_with<T>(
    kind: ClientKind,
    open: &mut dyn FnMut(&str, c_int) -> OpenAttempt<T>,
) -> Result<(T, bool), String> {
    let (name, exact) = client_name(kind);
    let base = JACK_NO_START_SERVER;
    let options = if exact {
        base | JACK_USE_EXACT_NAME
    } else {
        base
    };
    let (handle, status) = open(name, options);
    if let Some(h) = handle {
        return Ok((h, false));
    }
    if exact && status & JACK_NAME_NOT_UNIQUE != 0 {
        let (handle, status) = open(name, base);
        return handle
            .map(|h| (h, true))
            .ok_or_else(|| open_error(name, status));
    }
    Err(open_error(name, status))
}

fn open_error(name: &str, status: c_int) -> String {
    format!("JACK: the server refused client \"{name}\" (status {status:#x}); is it running?")
}

/// An open client; dropping it closes it.
pub struct Client {
    api: &'static JackApi,
    handle: JackClient,
    /// An `App` open had to give up exact naming.
    pub name_fallback: bool,
}

impl Client {
    pub fn open(kind: ClientKind) -> Result<Client, String> {
        let api = api::library().as_ref().map_err(|e| format!("JACK: {e}"))?;
        let (handle, name_fallback) = open_with(kind, &mut |name, options| {
            let c_name = CString::new(name).expect("client names have no NUL");
            let mut status: c_int = 0;
            // SAFETY: the variadic tail is empty (no server name, no UUID).
            let h = unsafe { (api.fns.client_open)(c_name.as_ptr(), options, &mut status) };
            ((!h.is_null()).then_some(h), status)
        })?;
        Ok(Client {
            api,
            handle,
            name_fallback,
        })
    }

    /// A client over a fake function table.
    #[cfg(test)]
    pub fn from_parts(api: &'static JackApi, handle: JackClient) -> Client {
        Client {
            api,
            handle,
            name_fallback: false,
        }
    }

    pub fn api(&self) -> &'static JackApi {
        self.api
    }

    pub fn sample_rate(&self) -> u32 {
        // SAFETY: `handle` is open until drop.
        unsafe { (self.api.fns.get_sample_rate)(self.handle) }
    }

    pub fn handle(&self) -> JackClient {
        self.handle
    }

    /// Registers one audio port of this client; `flags` is `PORT_IS_INPUT` or `PORT_IS_OUTPUT`.
    pub fn register_port(&self, name: &str, flags: c_ulong) -> Result<JackPort, String> {
        let c_name = CString::new(name).expect("port names have no NUL");
        let c_type = CString::new(AUDIO_PORT_TYPE).expect("no NUL");
        // SAFETY: `handle` is open; both strings outlive the call.
        let port = unsafe {
            (self.api.fns.port_register)(self.handle, c_name.as_ptr(), c_type.as_ptr(), flags, 0)
        };
        if port.is_null() {
            Err(format!("JACK: could not register port \"{name}\""))
        } else {
            Ok(port)
        }
    }

    /// Starts the callbacks.
    pub fn activate(&self) -> Result<(), String> {
        // SAFETY: as above.
        match unsafe { (self.api.fns.activate)(self.handle) } {
            0 => Ok(()),
            code => Err(format!("JACK: activate failed ({code})")),
        }
    }

    /// Stops the callbacks; none runs after it returns.
    pub fn deactivate(&self) -> Result<(), String> {
        // SAFETY: as above.
        match unsafe { (self.api.fns.deactivate)(self.handle) } {
            0 => Ok(()),
            code => Err(format!("JACK: deactivate failed ({code})")),
        }
    }

    /// The quantum. Before the buffer-size callback has run after `activate` it can read 0 or
    /// only the request; do not trust it until then.
    #[allow(dead_code)] // read by the live test; the stream open (J1b1) uses it
    pub fn buffer_size(&self) -> u32 {
        // SAFETY: as above.
        unsafe { (self.api.fns.get_buffer_size)(self.handle) }
    }

    /// Forces the server's quantum for every client; non-zero is a refusal. Applies
    /// asynchronously: the buffer-size callback confirms it.
    pub fn set_buffer_size(&self, frames: u32) -> c_int {
        // SAFETY: `handle` is open until drop.
        unsafe { (self.api.fns.set_buffer_size)(self.handle, frames) }
    }

    /// The name the server gave this client.
    pub fn name(&self) -> String {
        // SAFETY: as above; the string belongs to the client.
        text(unsafe { (self.api.fns.get_client_name)(self.handle) }).unwrap_or_default()
    }

    /// The server library's version string, when the library offers it.
    pub fn server_version(&self) -> Option<String> {
        // SAFETY: a static string.
        self.api
            .fns
            .get_version_string
            .and_then(|f| text(unsafe { f() }))
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        // SAFETY: closed exactly once.
        unsafe { (self.api.fns.client_close)(self.handle) };
    }
}

fn text(p: *const c_char) -> Option<String> {
    // SAFETY: a NUL-terminated string JACK owns, copied at once.
    (!p.is_null()).then(|| unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
}
