//! Two fixed requests addressed to the EWMH check window on this X screen.
//! Like key events, these requests trust clients with access to the display.
use super::*;

const RELOAD: u32 = 1;
const RESTART: u32 = 2;

pub(super) fn decode(data: [u32; 5]) -> Option<Action> {
    match data {
        [RELOAD, 0, 0, 0, 0] => Some(Action::Reload),
        [RESTART, 0, 0, 0, 0] => Some(Action::Restart),
        _ => None,
    }
}

/// Success means X accepted the send. The running WM applies it asynchronously.
pub fn request_lifecycle(command: &str) -> Result<(), Box<dyn std::error::Error>> {
    let opcode = match command {
        "reload" => RELOAD,
        "restart" => RESTART,
        _ => return Err("unknown lifecycle command".into()),
    };
    let (conn, screen) = XConn::connect(None)?;
    let root = conn
        .setup()
        .roots
        .get(screen)
        .ok_or("unknown X screen")?
        .root;
    let missing = "no compatible Maverick running on this X screen";
    let check = conn
        .intern_atom(true, b"_NET_SUPPORTING_WM_CHECK")?
        .reply()?
        .atom;
    let message = conn
        .intern_atom(true, b"_MAVERICK_LIFECYCLE_V1")?
        .reply()?
        .atom;
    if check == 0 || message == 0 {
        return Err(missing.into());
    }
    let read_window = |win, property| -> Result<Window, Box<dyn std::error::Error>> {
        let reply = conn
            .get_property(false, win, property, AtomEnum::WINDOW, 0, 1)?
            .reply()?;
        if reply.bytes_after != 0 || reply.type_ != u32::from(AtomEnum::WINDOW) {
            return Err(missing.into());
        }
        Ok(reply
            .value32()
            .and_then(|mut words| words.next())
            .filter(|w| *w != 0)
            .ok_or(missing)?)
    };
    let wm = read_window(root, check)?;
    if read_window(wm, check)? != wm || read_window(wm, message)? != wm {
        return Err(missing.into());
    }
    let event = ClientMessageEvent::new(32, wm, message, [opcode, 0, 0, 0, 0]);
    conn.send_event(false, wm, EventMask::NO_EVENT, event)?
        .check()?;
    Ok(())
}
