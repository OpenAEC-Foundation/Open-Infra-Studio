use std::sync::{mpsc, Mutex};
use std::time::Duration;

use ocs_plugin_api::host::codec::{EntityType, Handle};
use ocs_plugin_api::host::{CommandRequest, HostNotification};
use ocs_plugin_api::ipc::protocol::PluginRequest;

use crate::bridge;
use crate::lang::tr;

struct Waiting {
    tab: u64,
    running: &'static str,
    ended: mpsc::Sender<()>,
}

static WAITING: Mutex<Option<Waiting>> = Mutex::new(None);

pub fn notice(notification: &HostNotification) {
    let mut waiting = WAITING.lock().unwrap();
    let Some(wait) = waiting.as_ref() else { return };
    match notification {
        HostNotification::CommandStateChanged { tab_id, command } if *tab_id == wait.tab && command.as_deref() != Some(wait.running) => {
            let _ = wait.ended.send(());
            *waiting = None;
        }
        HostNotification::DocumentTabClosed { tab_id } | HostNotification::DocumentOpened { tab_id } if *tab_id == wait.tab => *waiting = None,
        _ => {}
    }
}

fn end_of(tab: u64, running: &'static str) -> mpsc::Receiver<()> {
    let (ended, end) = mpsc::channel();
    *WAITING.lock().unwrap() = Some(Waiting { tab, running, ended });
    end
}

fn start(tab: u64, command: &'static str) -> Result<mpsc::Receiver<()>, String> {
    let end = end_of(tab, command);
    bridge::command_step(CommandRequest::Start { name: command.into() }).map(|_| end)
}

fn start_instead_of_running(command: &'static str) -> Result<mpsc::Receiver<()>, String> {
    let tab = bridge::target().ok_or_else(|| tr("geen tekening actief", "no active drawing"))?.tab_id;
    match start(tab, command) {
        Err(error) if error == bridge::COMMAND_ACTIVE => {
            let idle = end_of(tab, "");
            bridge::command_step(CommandRequest::Cancel)?;
            let _ = idle.recv_timeout(Duration::from_secs(1));
            start(tab, command)
        }
        started => started,
    }
}

fn count(kind: &str) -> Result<u64, String> {
    Ok(bridge::query_page(&serde_json::json!({"type": kind, "limit": 1}))?.count)
}

pub fn drawn_by_hand<T>(command: &'static str, answers: &[&str], kind: &str, read: impl FnOnce(&EntityType) -> Result<T, String>) -> Result<Option<T>, String> {
    let end = start_instead_of_running(command)?;
    let before = count(kind)?;
    for answer in answers {
        bridge::command_step(CommandRequest::Token { text: (*answer).into() })?;
    }
    if end.recv().is_err() {
        return Ok(None);
    }
    let Some(drawn) = bridge::query_page(&serde_json::json!({"type": kind, "offset": before, "limit": 1}))?.entities.pop() else {
        return Ok(None);
    };
    let read = read(&drawn)?;
    take_back(drawn.common().handle, kind, before)?;
    Ok(Some(read))
}

fn take_back(drawn: Handle, kind: &str, before: u64) -> Result<(), String> {
    bridge::run_unseen("U")?;
    if count(kind)? > before {
        bridge::run_unseen("REDO")?;
        bridge::request(PluginRequest::RemoveEntities { handles: vec![drawn] })?;
    }
    Ok(())
}

pub fn turn_by_hand(placed: Handle, around: [f64; 3]) -> Result<(), String> {
    bridge::select(&[placed])?;
    match bridge::command_step(CommandRequest::Start { name: "ROTATE".into() }) {
        Ok(_) => bridge::command_step(CommandRequest::Point { point: around }).map(|_| ()),
        Err(error) if error == bridge::COMMAND_ACTIVE => Ok(()),
        Err(error) => Err(error),
    }
}
