//! Ableton Link's texts in the Top menu: the sync menu's entry, the BPM field's peer marker
//! and tooltip. A pure view, so the strings are tested without drawing.

#[cfg(test)]
mod tests;

/// Enabled and alone this long, the tooltip says where to look.
pub(crate) const NO_PEERS_HINT_AFTER_SECS: f64 = 10.0;

const NO_PEERS_HINT: &str = "No peers found. Other Ableton Link apps must be on the same \
     network, and a firewall must allow UDP port 20808.";

/// What the Top menu shows of Ableton Link.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct LinkView {
    /// The sync menu's checkbox label.
    pub(crate) menu_label: String,
    /// The Start Stop Sync checkbox's label under the entry: offered only while Link is on.
    pub(crate) start_stop_label: Option<&'static str>,
    /// The peer count beside the BPM field, in the place of "EXT" (`None` while off); 9+ caps it.
    pub(crate) marker: Option<String>,
    /// The BPM field's tooltip while on (`None` while off: the sync mode's own text stays).
    pub(crate) tooltip: Option<String>,
}

fn peers_text(peers: usize) -> String {
    match peers {
        0 => "no peers".to_string(),
        1 => "1 peer".to_string(),
        n => format!("{n} peers"),
    }
}

/// `alone_secs`: how long Link has been on without a peer (0 with peers).
pub(crate) fn link_view(on: bool, peers: usize, alone_secs: f64) -> LinkView {
    if !on {
        return LinkView {
            menu_label: "Ableton Link: Disabled".to_string(),
            start_stop_label: None,
            marker: None,
            tooltip: None,
        };
    }
    let mut tooltip = format!("Ableton Link: Enabled, {}", peers_text(peers));
    if peers == 0 && alone_secs >= NO_PEERS_HINT_AFTER_SECS {
        tooltip.push('\n');
        tooltip.push_str(NO_PEERS_HINT);
    }
    LinkView {
        menu_label: format!("Ableton Link: Enabled ({})", peers_text(peers)),
        start_stop_label: Some("Start Stop Sync"),
        marker: Some(if peers > 9 {
            "9+".to_string()
        } else {
            peers.to_string()
        }),
        tooltip: Some(tooltip),
    }
}
