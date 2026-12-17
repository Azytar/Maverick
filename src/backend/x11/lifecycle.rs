//! Two fixed requests addressed to the EWMH check window on this X screen.
//! Like key events, these requests trust clients with access to the display.
use super::*;
use x11rb::protocol::ErrorKind;

const RELOAD: u32 = 1;
const RESTART: u32 = 2;
const MISSING: &str = "no compatible Maverick running on this X screen";

pub(super) fn decode(data: [u32; 5]) -> Option<Action> {
    match data {
        [RELOAD, 0, 0, 0, 0] => Some(Action::Reload),
        [RESTART, 0, 0, 0, 0] => Some(Action::Restart),
        _ => None,
    }
}

// A dead WM can leave a stale root property or disappear just before SendEvent.
fn request_error(error: ReplyError) -> Box<dyn std::error::Error> {
    match error {
        ReplyError::X11Error(e) if e.error_kind == ErrorKind::Window => MISSING.into(),
        other => other.into(),
    }
}

fn window_id(reply: GetPropertyReply) -> Option<Window> {
    if reply.type_ != u32::from(AtomEnum::WINDOW) || reply.bytes_after != 0 || reply.value_len != 1
    {
        return None;
    }
    reply.value32()?.next().filter(|&id| id != x11rb::NONE)
}

/// Success means X accepted the send. The running WM applies it asynchronously.
pub fn request_lifecycle(command: &str) -> Result<(), Box<dyn std::error::Error>> {
    let opcode = match command {
        "reload" => RELOAD,
        "restart" => RESTART,
        _ => return Err("unknown lifecycle command".into()),
    };
    let (conn, screen) = maverick_x11::connect_lifecycle()?;
    let root = conn
        .setup()
        .roots
        .get(screen)
        .ok_or("unknown X screen")?
        .root;
    // Queue independent requests together. Discovery never creates atoms.
    let check = conn.intern_atom(true, b"_NET_SUPPORTING_WM_CHECK")?;
    let message = conn.intern_atom(true, b"_MAVERICK_LIFECYCLE_V1")?;
    let (check, message) = (check.reply()?.atom, message.reply()?.atom);
    if check == 0 || message == 0 {
        return Err(MISSING.into());
    }

    let property = |win, atom: Atom| conn.get_property(false, win, atom, AtomEnum::WINDOW, 0, 1);
    let wm = window_id(property(root, check)?.reply().map_err(request_error)?)
        .filter(|&id| id != root)
        .ok_or(MISSING)?;
    let owner = property(wm, check)?;
    let marker = property(wm, message)?;
    for cookie in [owner, marker] {
        if window_id(cookie.reply().map_err(request_error)?) != Some(wm) {
            return Err(MISSING.into());
        }
    }
    let event = ClientMessageEvent::new(32, wm, message, [opcode, 0, 0, 0, 0]);
    let sent = conn.send_event(false, wm, EventMask::NO_EVENT, event)?;
    sent.check().map_err(request_error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_two_exact_requests_decode() {
        assert!(matches!(decode([RELOAD, 0, 0, 0, 0]), Some(Action::Reload)));
        assert!(matches!(
            decode([RESTART, 0, 0, 0, 0]),
            Some(Action::Restart)
        ));
        assert!(decode([0; 5]).is_none());
        assert!(decode([3, 0, 0, 0, 0]).is_none());
        for opcode in [RELOAD, RESTART] {
            for word in 1..5 {
                let mut data = [opcode, 0, 0, 0, 0];
                data[word] = 1;
                assert!(decode(data).is_none(), "reserved word {word} was accepted");
            }
        }
    }
}
