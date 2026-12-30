use std::sync::{mpsc, Mutex};
use std::time::Duration;

use ocs_plugin_api::host::codec::{EntityType, Handle};
use ocs_plugin_api::host::{CommandRequest, HostNotification};
use ocs_plugin_api::ipc::protocol::PluginRequest;

use crate::bridge;
use crate::lang::tr;

pub(crate) const SAME_POINT_M: f64 = 1e-6;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum PathOrder {
    Forward,
    Reverse,
}

pub(crate) fn path_order<const N: usize>((a, a_closed): (&[[f64; N]], bool), (b, b_closed): (&[[f64; N]], bool), tol: f64) -> Option<(PathOrder, usize)> {
    let shape = |pts: &[[f64; N]], closed| {
        let n = pts.len();
        let repeated = n > 3 && (pts[0][0] - pts[n - 1][0]).hypot(pts[0][1] - pts[n - 1][1]) <= tol;
        (n - usize::from(repeated), closed || repeated)
    };
    let (n, closed) = shape(a, a_closed);
    if n < 2 || (n, closed) != shape(b, b_closed) {
        return None;
    }
    let near = |i: usize, j: usize| (a[i][0] - b[j][0]).hypot(a[i][1] - b[j][1]) <= tol;
    for start in 0..if closed { n } else { 1 } {
        if (0..n).all(|i| near(i, (start + i) % n)) {
            return Some((PathOrder::Forward, start));
        }
        if (0..n).all(|i| near(i, (start + n - 1 - i) % n)) {
            return Some((PathOrder::Reverse, start));
        }
    }
    None
}

#[derive(PartialEq)]
enum Happened {
    Selected,
    Ended,
}

struct Waiting {
    tab: u64,
    running: &'static str,
    tell: mpsc::Sender<Happened>,
}

static WAITING: Mutex<Option<Waiting>> = Mutex::new(None);

pub fn notice(notification: &HostNotification) {
    let mut waiting = WAITING.lock().unwrap();
    let Some(wait) = waiting.as_ref() else { return };
    match notification {
        HostNotification::CommandStateChanged { tab_id, command } if *tab_id == wait.tab && command.as_deref() != Some(wait.running) => {
            let _ = wait.tell.send(Happened::Ended);
            *waiting = None;
        }
        HostNotification::SelectionChangedDigest { tab_id, .. } if *tab_id == wait.tab => {
            let _ = wait.tell.send(Happened::Selected);
        }
        HostNotification::DocumentTabClosed { tab_id } | HostNotification::DocumentOpened { tab_id } if *tab_id == wait.tab => *waiting = None,
        _ => {}
    }
}

fn follow(tab: u64, running: &'static str) -> mpsc::Receiver<Happened> {
    let (tell, told) = mpsc::channel();
    *WAITING.lock().unwrap() = Some(Waiting { tab, running, tell });
    told
}

fn start(tab: u64, command: &'static str) -> Result<mpsc::Receiver<Happened>, String> {
    let told = follow(tab, command);
    bridge::command_step(CommandRequest::Start { name: command.into() }).map(|_| told)
}

fn end_what_runs(tab: u64) -> Result<(), String> {
    if bridge::a_command_of_ours_waits_in(tab) {
        return Err(tr(
            "Een andere opdracht van Open Infra wacht nog in de tekening. Maak die eerst af, of druk in het venster van Open CAD Studio op Esc. Klik daarna opnieuw op de knop.",
            "Another Open Infra command is still waiting in the drawing. Finish it first, or press Esc in the Open CAD Studio window. Then click the button again.",
        ).into());
    }
    bridge::command_step(CommandRequest::Cancel).map(|_| ())
}

fn active_tab() -> Result<u64, String> {
    bridge::target().map(|target| target.tab_id).ok_or_else(|| tr("geen tekening actief", "no active drawing").into())
}

fn start_instead_of_running(command: &'static str) -> Result<mpsc::Receiver<Happened>, String> {
    let tab = active_tab()?;
    match start(tab, command) {
        Err(error) if error == bridge::COMMAND_ACTIVE => {
            let idle = follow(tab, "");
            end_what_runs(tab)?;
            while idle.recv_timeout(Duration::from_secs(1)) == Ok(Happened::Selected) {}
            start(tab, command)
        }
        started => started,
    }
}

pub fn clicked_by_hand(fits: fn(Handle) -> bool, ask_again: &str) -> Result<Option<Handle>, String> {
    bridge::select(&[])?;
    let told = start_instead_of_running("SELECT")?;
    while told.recv() == Ok(Happened::Selected) {
        let clicked = bridge::selection_now()?;
        if clicked.is_empty() {
            continue;
        }
        let fitting = clicked.into_iter().find(|&one| fits(one));
        if fitting.is_some() {
            end_what_runs(active_tab()?)?;
        } else {
            bridge::info(ask_again);
        }
        bridge::select(&[])?;
        if fitting.is_some() {
            return Ok(fitting);
        }
    }
    Ok(None)
}

fn count(kind: &str) -> Result<u64, String> {
    Ok(bridge::query_page(&serde_json::json!({"type": kind, "limit": 1}))?.count)
}

pub fn drawn_by_hand<T>(command: &'static str, answers: &[&str], kind: &str, read: impl FnOnce(&EntityType) -> Result<T, String>) -> Result<Option<T>, String> {
    let told = start_instead_of_running(command)?;
    let before = count(kind)?;
    for answer in answers {
        bridge::command_step(CommandRequest::Token { text: (*answer).into() })?;
    }
    if !told.iter().any(|happened| happened == Happened::Ended) {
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
