//! Transient X11 property used only by our own re-exec, never ordinary startup.

use super::*;
use maverick_core::types::restart::{RestartState, MAX_WORDS};

pub(super) const HANDOFF_ENV: &str = "MAVERICK_RESTART_PID";

/// Only our own re-exec keeps the PID. The X11 property carries layout data
/// and can disappear independently of the processes started by this session.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Startup {
    Cold,
    Restart,
}

impl Startup {
    pub(crate) fn detect() -> Self {
        let marker = std::env::var(HANDOFF_ENV).ok();
        // Consume it before a child can inherit it.
        std::env::remove_var(HANDOFF_ENV);
        Self::from_marker(marker.as_deref(), std::process::id())
    }

    fn from_marker(marker: Option<&str>, pid: u32) -> Self {
        if marker == Some(pid.to_string().as_str()) {
            Self::Restart
        } else {
            Self::Cold
        }
    }
}

pub(super) struct Handoff {
    pub layout: RestartState,
    geometry_changed: bool,
}

fn geometry_settings(cfg: &Cfg) -> [u32; 4] {
    [
        cfg.gaps_inner,
        cfg.gaps_outer,
        u32::from(cfg.smart_gaps),
        cfg.border_w,
    ]
}

pub(super) fn take(
    conn: &XConn,
    root: Window,
    atom: Atom,
    startup: Startup,
    cfg: &Cfg,
) -> Option<Handoff> {
    if startup == Startup::Cold {
        let _ = conn.delete_property(root, atom);
        return None;
    }
    let reply = conn
        .get_property(true, root, atom, AtomEnum::CARDINAL, 0, MAX_WORDS as u32)
        .ok()?
        .reply()
        .ok()?;
    let _ = conn.delete_property(root, atom);
    let words: Vec<u32> = reply.value32()?.collect();
    let (&pid, words) = words.split_first()?;
    if pid != std::process::id() || reply.bytes_after != 0 {
        return None;
    }
    let (geometry, words) = words.split_first_chunk::<4>()?;
    let snapshot = RestartState::decode(words);
    if snapshot.is_none() {
        log::warn!("restart: invalid layout handoff; adopting windows normally");
    }
    snapshot.map(|layout| Handoff {
        layout,
        geometry_changed: *geometry != geometry_settings(cfg),
    })
}

impl WindowManager {
    /// The kernel closes the X socket only when exec succeeds. Until then
    /// this exact connection owns redirect, the check window and every grab.
    pub(super) fn restart(&mut self) {
        use std::os::unix::process::CommandExt;

        if self.shutdown_deadline.is_some() {
            log::warn!("restart ignored during shutdown");
            return;
        }
        if let Err(error) = maverick_sys::close_on_exec(self.conn.as_ref()) {
            log::error!("restart cancelled: cannot protect X descriptor: {error}");
            return;
        }
        // Resolve the running image through procfs, even if its original
        // pathname was replaced or unlinked after launch.
        let mut command = std::process::Command::new("/proc/self/exe");
        command
            .arg0("maverick")
            .args(&self.launch_args)
            .env(HANDOFF_ENV, std::process::id().to_string());

        if let Err(error) = self.save_restart() {
            log::error!("restart cancelled: could not preserve layout: {error}");
            return;
        }
        if !self.managed.stop_all() {
            self.cancel_restart();
            log::error!("restart cancelled: managed children are still exiting");
            return;
        }

        self.dump_diagnostics(TraceEnd::RestartAttempt);
        crate::fault::inject(crate::fault::FaultPoint::BeforeX11Release);
        crate::fault::inject(crate::fault::FaultPoint::BeforeExec);
        let error = command.exec();

        // Command may have reset SIGPIPE before exec returned an error.
        crate::install_signals();
        self.cancel_restart();
        log::error!("restart exec failed: {error}. Continuing the current session");
    }

    fn cancel_restart(&mut self) {
        if let Err(error) = self.discard_handoff() {
            log::warn!("restart: could not discard layout handoff: {error}");
        }
        // A child still stopping stays tracked until its pidfd is ready.
        // Ordinary autostart commands are never replayed here.
        self.managed.reconcile(&self.engine.cfg.managed);
    }

    fn discard_handoff(&self) -> Result<(), Box<dyn std::error::Error>> {
        self.conn
            .delete_property(self.root, self.atoms.maverick_restart)?
            .check()?;
        Ok(())
    }

    fn save_restart(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        self.flush_pending()?;
        let mut words = vec![std::process::id()];
        words.extend(geometry_settings(&self.engine.cfg));
        words.extend(
            RestartState::encode(&self.engine.state)
                .ok_or("layout exceeds restart handoff limit")?,
        );
        if words.len() > MAX_WORDS {
            return Err("layout exceeds restart handoff limit".into());
        }
        crate::fault::inject(crate::fault::FaultPoint::BeforeSnapshotPersist);
        self.conn
            .change_property32(
                PropMode::REPLACE,
                self.root,
                self.atoms.maverick_restart,
                AtomEnum::CARDINAL,
                &words,
            )?
            .check()?;
        crate::fault::inject(crate::fault::FaultPoint::AfterSnapshotPersist);
        Ok(())
    }

    pub(super) fn restore_restart(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        let Some(snapshot) = self.restart_snapshot.take() else {
            return Ok(());
        };
        let changed = snapshot
            .layout
            .apply(&mut self.engine.state, self.engine.cfg.column_width)
            || snapshot.geometry_changed;
        if changed {
            for mi in 0..self.engine.state.monitors.len() {
                self.retarget_cameras(mi);
            }
        }
        self.execute(Effect::RefreshDesktops)?;
        let current = self
            .engine
            .state
            .mon()
            .map(|mon| mon.active_index())
            .unwrap_or(0);
        self.execute(Effect::SetCurrentDesktop(current))?;
        let wins: Vec<_> = self.engine.state.clients.keys().copied().collect();
        for win in wins {
            let client = &self.engine.state.clients[&win];
            let ws = self.engine.state.monitors[client.monitor]
                .view_index(client.workspace)
                .unwrap_or(0);
            self.execute(Effect::SetWindowDesktop { win, ws })?;
            self.sync_window_prefs(win);
            self.write_net_wm_state(win);
        }
        log::info!("restart: restored logical window layout");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::Startup;

    #[test]
    fn only_the_current_process_marker_identifies_a_restart() {
        assert_eq!(Startup::from_marker(Some("42"), 42), Startup::Restart);
        for marker in [None, Some(""), Some("41"), Some("042"), Some("invalid")] {
            assert_eq!(Startup::from_marker(marker, 42), Startup::Cold);
        }
    }
}
