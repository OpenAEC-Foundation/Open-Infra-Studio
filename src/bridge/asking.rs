use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use ocs_plugin_api::host::{PluginRequestError, PluginRequestSender};
use ocs_plugin_api::ipc::protocol::{PluginRequest, PluginResponse};
use ocs_plugin_api::ops::{OpItemOutcome, OpRequest, OpUndo, OpUndoMode, OP_CREATE};

const DRAWING_ANSWERS_WITHIN: Duration = Duration::from_secs(30);
const ASK_AGAIN_AFTER: Duration = Duration::from_millis(10);

static DRAWINGS_WITH_AN_OPEN_COMMAND: Mutex<Vec<u64>> = Mutex::new(Vec::new());
static STEPS: AtomicU64 = AtomicU64::new(0);
thread_local! { static HOST_WAITS_FOR_THIS_THREAD: Cell<bool> = const { Cell::new(false) }; }

pub(super) fn host_waits_for_this_thread() -> bool {
    HOST_WAITS_FOR_THIS_THREAD.get()
}

pub(super) fn the_host_waits_for_this_thread(waits: bool) {
    HOST_WAITS_FOR_THIS_THREAD.set(waits);
}

pub(super) struct HostStep;

impl HostStep {
    pub(super) fn begin() -> Self {
        the_host_waits_for_this_thread(true);
        STEPS.fetch_add(1, SeqCst);
        Self
    }
}

impl Drop for HostStep {
    fn drop(&mut self) {
        STEPS.fetch_add(1, SeqCst);
    }
}

pub(super) struct OpenCommand {
    tab: u64,
}

impl OpenCommand {
    pub(super) fn on(tab: u64) -> Self {
        STEPS.fetch_add(1, SeqCst);
        drawings_with_an_open_command().push(tab);
        Self { tab }
    }
}

impl Drop for OpenCommand {
    fn drop(&mut self) {
        STEPS.fetch_add(1, SeqCst);
        let mut open = drawings_with_an_open_command();
        if let Some(this) = open.iter().position(|tab| *tab == self.tab) {
            open.swap_remove(this);
        }
    }
}

fn drawings_with_an_open_command() -> MutexGuard<'static, Vec<u64>> {
    DRAWINGS_WITH_AN_OPEN_COMMAND.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn a_command_of_ours_waits_in(tab: u64) -> bool {
    drawings_with_an_open_command().contains(&tab)
}

#[derive(Clone, Copy, PartialEq)]
enum SentTwice {
    PassedOnTheFirstTime,
    Reads,
    LeavesTheSame,
    AnswerTellsItWasDone,
    MovesTheUndoGroup { open: bool },
    MayDoubleWork,
}

fn when_sent_twice(req: &PluginRequest) -> SentTwice {
    use PluginRequest as Q;
    match req {
        Q::PushInfo { .. } | Q::PushOutput { .. } | Q::PushError { .. } => SentTwice::PassedOnTheFirstTime,
        Q::DocumentSnapshot | Q::OpenDocumentView | Q::OpenDocumentViewV4 { .. } | Q::GetTabId | Q::DocumentPath { .. } | Q::GetSystemVariable { .. }
        | Q::ReadRecord { .. } | Q::ReadXRecord { .. } | Q::ReadXRecords { .. } | Q::ListXRecords { .. } | Q::ListXRecordsWithEntries { .. }
        | Q::GetEntitiesBatch { .. } | Q::QueryEntities { .. } | Q::GetSelection | Q::EntityGrips { .. } | Q::SampleParametric { .. }
        | Q::PluginClassInstanceProperties { .. } | Q::ValidateParametricChain { .. } | Q::PanelSnapshot { .. } | Q::Xrefs | Q::PlotMediaNames { .. } => SentTwice::Reads,
        Q::OpInvoke { request } if super::operations::writes_nothing(request) => SentTwice::Reads,
        Q::CloseDocumentViewV4 { .. } | Q::BumpGeometry | Q::SetDirty | Q::SetSelection { .. } | Q::SetSystemVariable { .. }
        | Q::RegisterPanel { .. } | Q::UpdatePanel { .. } | Q::UpdatePanelValues { .. } | Q::RefreshPanelTable { .. }
        | Q::SetStatusText { .. } | Q::SetRibbonEnabled { .. } => SentTwice::LeavesTheSame,
        Q::AddEntity { .. } | Q::AddEntities { .. } | Q::UpdateEntity { .. } | Q::UpdateEntities { .. } | Q::UpdateEntitiesTransaction { .. }
        | Q::RemoveEntity { .. } | Q::RemoveEntities { .. } | Q::SetDrawOrder { .. } | Q::WriteRecord { .. } | Q::RemoveRecord { .. }
        | Q::CreateXRecord { .. } | Q::UpdateXRecord { .. } | Q::UpdateXRecords { .. } | Q::DeleteXRecord { .. }
        | Q::SetGeoLocation { .. } | Q::RemoveGeoLocation | Q::AddLayer { .. } | Q::ModifyLayer { .. }
        | Q::TableOperation { .. } | Q::RunCommand { .. } => SentTwice::AnswerTellsItWasDone,
        Q::BeginUndoGroup { .. } | Q::BeginUndoGroupJoining { .. } => SentTwice::MovesTheUndoGroup { open: true },
        Q::EndUndoGroup => SentTwice::MovesTheUndoGroup { open: false },
        _ => SentTwice::MayDoubleWork,
    }
}

fn asks_to_send_again(answer: &PluginResponse) -> bool {
    matches!(answer, PluginResponse::Error(e) if e.contains("send it again"))
}

fn comes_from_a_stand_in(answer: &PluginResponse) -> bool {
    asks_to_send_again(answer) || refusal(answer).is_some_and(|e| e.contains("not supported by this host"))
}

fn refusal(answer: &PluginResponse) -> Option<&String> {
    use PluginResponse as A;
    match answer {
        A::EntityPage(Err(e)) | A::GetEntitiesBatchResult(Err(e)) | A::EntityTransactionResult(Err(e)) | A::SetDrawOrderResult(Err(e)) => Some(e),
        A::XRecordEntries(Err(e)) | A::XRecordNames(Err(e)) | A::ReadXRecordsResult(Err(e)) | A::ListXRecordsWithEntriesResult(Err(e)) => Some(e),
        A::XRecordCreateResult(Err(e)) | A::XRecordUpdateResult(Err(e)) | A::XRecordDeleteResult(Err(e)) | A::UpdateXRecordsResult(Err(e)) => Some(e),
        A::SelectionResult(Err(e)) | A::SystemVariableResult(Err(e)) | A::GeoLocationSet(Err(e)) | A::GeoLocationRemoved(Err(e)) => Some(e),
        A::TableResult(Err(e)) | A::CommandResult(Err(e)) | A::SolidResult(Err(e)) => Some(e),
        _ => None,
    }
}

fn may_come_from_a_stand_in(answer: &PluginResponse) -> bool {
    use PluginResponse as A;
    match answer {
        A::Ok | A::Bool(false) | A::OptHandle(None) | A::Record(None) | A::SystemVariable(None) | A::DocumentPath(None) => true,
        A::Handle(handle) => handle.is_null(),
        A::Handles(handles) => handles.iter().all(|handle| handle.is_null()),
        A::Bools(each) => !each.contains(&true),
        A::Selection(handles) => handles.is_empty(),
        A::Document(document) => document.entities().next().is_none(),
        _ => comes_from_a_stand_in(answer),
    }
}

fn not_done() -> PluginRequestError {
    PluginRequestError(crate::lang::tr(
        "de tekening was bezet met een ander commando, dus dit is niet gedaan. Rond dat commando af en probeer het opnieuw",
        "the drawing was busy with another command, so this was not done. Finish that command and try again",
    ).into())
}

fn perhaps_done() -> PluginRequestError {
    PluginRequestError(crate::lang::tr(
        "de tekening was bezet met een ander commando, dus het is niet zeker of dit gedaan is. Rond dat commando af en kijk in de tekening voor je het opnieuw doet",
        "the drawing was busy with another command, so it is not certain that this was done. Finish that command and look at the drawing before you do it again",
    ).into())
}

fn belongs_to_another_plugin(answer: &PluginResponse) -> bool {
    matches!(answer, PluginResponse::Error(e) if e.contains("another plugin owns"))
}

fn another_plugin_is_busy() -> PluginRequestError {
    PluginRequestError(crate::lang::tr(
        "een andere plugin is nog bezig in deze tekening, dus dit is niet gedaan. Wacht even en probeer het opnieuw. Blijft dit zo, teken dan eerst een lijn met LINE; die kun je daarna wissen",
        "another plugin is still busy in this drawing, so this was not done. Wait a moment and try again. If it stays like this, first draw a line with LINE; you can erase it afterwards",
    ).into())
}

#[derive(Clone)]
struct UndoStep {
    label: String,
    joins: Option<Change>,
}

#[derive(Clone, Copy)]
pub(super) struct Change {
    pub(super) tab: u64,
    pub(super) version: u64,
}

impl UndoStep {
    fn begin(&self) -> PluginRequest {
        let label = self.label.clone();
        match self.joins {
            Some(Change { tab, version }) => PluginRequest::BeginUndoGroupJoining { label, tab_id: tab, version },
            None => PluginRequest::BeginUndoGroup { label },
        }
    }
}

#[derive(Default)]
pub(super) struct Asking {
    reached_after: AtomicU64,
    undo_group: Mutex<Option<UndoStep>>,
    left_open: AtomicBool,
    posting: AtomicBool,
}

impl Asking {
    pub(super) fn ask(&self, sender: &dyn PluginRequestSender, req: PluginRequest) -> Result<PluginResponse, PluginRequestError> {
        self.posting.store(false, SeqCst);
        self.close_what_stayed_open(sender);
        match req {
            PluginRequest::BeginUndoGroup { label } => self.open_the_undo_group(sender, UndoStep { label, joins: None }),
            PluginRequest::BeginUndoGroupJoining { label, tab_id: tab, version } => self.open_the_undo_group(sender, UndoStep { label, joins: Some(Change { tab, version }) }),
            PluginRequest::EndUndoGroup => self.close_the_undo_group(sender),
            req => self.ask_until_answered(sender, req),
        }
    }

    fn open_the_undo_group(&self, sender: &dyn PluginRequestSender, step: UndoStep) -> Result<PluginResponse, PluginRequestError> {
        let answer = self.ask_until_answered(sender, step.begin())
            .and_then(|answer| if belongs_to_another_plugin(&answer) { Err(another_plugin_is_busy()) } else { Ok(answer) });
        if matches!(answer, Ok(PluginResponse::Ok)) {
            *self.undo_group() = Some(step);
        } else {
            let _ = sender.post(PluginRequest::EndUndoGroup);
        }
        answer
    }

    fn close_the_undo_group(&self, sender: &dyn PluginRequestSender) -> Result<PluginResponse, PluginRequestError> {
        *self.undo_group() = None;
        let answer = self.ask_until_answered(sender, PluginRequest::EndUndoGroup);
        self.left_open.store(answer.is_err(), SeqCst);
        answer.map(|answer| if belongs_to_another_plugin(&answer) { PluginResponse::Ok } else { answer })
    }

    fn undo_group(&self) -> MutexGuard<'_, Option<UndoStep>> {
        self.undo_group.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn ask_until_answered(&self, sender: &dyn PluginRequestSender, req: PluginRequest) -> Result<PluginResponse, PluginRequestError> {
        if host_waits_for_this_thread() {
            return sender.request(req).and_then(|answer| if asks_to_send_again(&answer) { Err(not_done()) } else { Ok(answer) });
        }
        let sent_twice = when_sent_twice(&req);
        let passed_on = sent_twice == SentTwice::PassedOnTheFirstTime;
        let patience = if matches!(req, PluginRequest::SetStatusText { .. }) { Duration::ZERO } else { DRAWING_ANSWERS_WITHIN };
        let once_more = bincode::serialize(&req).map_err(|e| PluginRequestError(e.to_string()))?;
        let mut first = Some(req);
        let mut out_of_time: fn() -> PluginRequestError = not_done;
        let started = Instant::now();
        loop {
            let steps = STEPS.load(SeqCst);
            if passed_on || self.reaches_the_drawing(sender)? {
                let req = match first.take() {
                    Some(req) => req,
                    None => bincode::deserialize(&once_more).map_err(|e| PluginRequestError(e.to_string()))?,
                };
                self.keep_in_the_undo_group(sender, &req)?;
                let answer = sender.request(req)?;
                if belongs_to_another_plugin(&answer) && sent_twice == (SentTwice::MovesTheUndoGroup { open: true }) {
                    out_of_time = another_plugin_is_busy;
                } else if !asks_to_send_again(&answer) {
                    if passed_on || !may_come_from_a_stand_in(&answer) || undisturbed_since(steps, sender)? {
                        return Ok(answer);
                    }
                    match sent_twice {
                        _ if comes_from_a_stand_in(&answer) => {}
                        SentTwice::MovesTheUndoGroup { open } if undo_group_is(open, sender, started)? => return Ok(answer),
                        SentTwice::MayDoubleWork => return Err(perhaps_done()),
                        SentTwice::LeavesTheSame => out_of_time = perhaps_done,
                        SentTwice::MovesTheUndoGroup { .. } | SentTwice::PassedOnTheFirstTime | SentTwice::Reads | SentTwice::AnswerTellsItWasDone => {}
                    }
                }
            }
            if started.elapsed() >= patience {
                return Err(out_of_time());
            }
            std::thread::sleep(ASK_AGAIN_AFTER);
        }
    }

    pub(super) fn arrives_unanswered(&self, sender: &dyn PluginRequestSender) -> Result<bool, PluginRequestError> {
        Ok(drawings_with_an_open_command().is_empty() && self.reaches_the_drawing(sender)?)
    }

    pub(super) fn post(&self, sender: &dyn PluginRequestSender, req: PluginRequest) -> Result<(), PluginRequestError> {
        if host_waits_for_this_thread() || self.posting.swap(true, SeqCst) {
            self.keep_in_the_undo_group_unanswered(sender, &req)?;
        } else {
            self.keep_in_the_undo_group(sender, &req)?;
        }
        sender.post(req)
    }

    fn keep_in_the_undo_group_unanswered(&self, sender: &dyn PluginRequestSender, req: &PluginRequest) -> Result<(), PluginRequestError> {
        let group = self.undo_group();
        match group.as_ref().filter(|_| when_sent_twice(req) == SentTwice::AnswerTellsItWasDone) {
            Some(step) => sender.post(step.begin()),
            None => Ok(()),
        }
    }

    fn keep_in_the_undo_group(&self, sender: &dyn PluginRequestSender, req: &PluginRequest) -> Result<(), PluginRequestError> {
        if when_sent_twice(req) != SentTwice::AnswerTellsItWasDone {
            return Ok(());
        }
        let Some(step) = self.undo_group().clone() else { return Ok(()) };
        self.ask_until_answered(sender, step.begin())?;
        if self.undo_group().is_none() {
            sender.post(PluginRequest::EndUndoGroup)?;
        }
        Ok(())
    }

    fn close_what_stayed_open(&self, sender: &dyn PluginRequestSender) {
        if self.left_open.load(SeqCst) && !host_waits_for_this_thread() && sender.request(PluginRequest::EndUndoGroup).is_ok_and(|answer| !asks_to_send_again(&answer)) {
            self.left_open.store(false, SeqCst);
        }
    }

    fn reaches_the_drawing(&self, sender: &dyn PluginRequestSender) -> Result<bool, PluginRequestError> {
        let steps = STEPS.load(SeqCst);
        if self.reached_after.load(SeqCst) == steps {
            return Ok(true);
        }
        let reached = drawing_answers(sender)?;
        if reached {
            self.reached_after.store(steps, SeqCst);
        }
        Ok(reached)
    }
}

fn drawing_answers(sender: &dyn PluginRequestSender) -> Result<bool, PluginRequestError> {
    sender.request(PluginRequest::UpdateXRecords { updates: Vec::new() }).map(|answer| !comes_from_a_stand_in(&answer))
}

fn undisturbed_since(steps: u64, sender: &dyn PluginRequestSender) -> Result<bool, PluginRequestError> {
    Ok((drawings_with_an_open_command().is_empty() || drawing_answers(sender)?) && STEPS.load(SeqCst) == steps)
}

fn undo_group_is(open: bool, sender: &dyn PluginRequestSender, started: Instant) -> Result<bool, PluginRequestError> {
    while started.elapsed() < DRAWING_ANSWERS_WITHIN {
        let mut join_and_make_nothing = OpRequest::new(1, OP_CREATE, 1, "{}".into());
        join_and_make_nothing.undo = Some(OpUndo { label: "Open Infra".into(), mode: OpUndoMode::JoinExisting });
        if let PluginResponse::OpResult(answer) = sender.request(PluginRequest::OpInvoke { request: Box::new(join_and_make_nothing) })? {
            match answer.results.first().map(|result| &result.outcome) {
                Some(OpItemOutcome::Rejected { code, .. }) if code == "OpFailed" => {}
                Some(OpItemOutcome::Rejected { code, .. }) if code == "NoOpenGroup" => return Ok(!open),
                Some(OpItemOutcome::Rejected { code, .. }) if code == "InactiveTab" => return Ok(true),
                _ => return Ok(open),
            }
        }
        std::thread::sleep(ASK_AGAIN_AFTER);
    }
    Err(perhaps_done())
}
