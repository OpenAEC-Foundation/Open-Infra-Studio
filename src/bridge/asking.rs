use std::cell::Cell;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use ocs_plugin_api::host::{PluginRequestError, PluginRequestSender};
use ocs_plugin_api::ipc::protocol::{PluginRequest, PluginResponse};
use ocs_plugin_api::ops::{OpItemOutcome, OpRequest, OpUndo, OpUndoMode, OP_CREATE};

const DRAWING_ANSWERS_WITHIN: Duration = Duration::from_secs(30);
const ASK_AGAIN_AFTER: Duration = Duration::from_millis(10);

static COMMANDS_OPEN: AtomicUsize = AtomicUsize::new(0);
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

pub(super) struct OpenCommand;

impl OpenCommand {
    pub(super) fn new() -> Self {
        STEPS.fetch_add(1, SeqCst);
        COMMANDS_OPEN.fetch_add(1, SeqCst);
        Self
    }
}

impl Drop for OpenCommand {
    fn drop(&mut self) {
        STEPS.fetch_add(1, SeqCst);
        COMMANDS_OPEN.fetch_sub(1, SeqCst);
    }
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
        Q::CloseDocumentViewV4 { .. } | Q::BumpGeometry | Q::SetDirty | Q::SetSelection { .. } | Q::SetSystemVariable { .. }
        | Q::RegisterPanel { .. } | Q::UpdatePanel { .. } | Q::UpdatePanelValues { .. } | Q::RefreshPanelTable { .. }
        | Q::SetStatusText { .. } | Q::SetRibbonEnabled { .. } => SentTwice::LeavesTheSame,
        Q::AddEntity { .. } | Q::AddEntities { .. } | Q::UpdateEntity { .. } | Q::UpdateEntities { .. } | Q::UpdateEntitiesTransaction { .. }
        | Q::RemoveEntity { .. } | Q::RemoveEntities { .. } | Q::SetDrawOrder { .. } | Q::WriteRecord { .. } | Q::RemoveRecord { .. }
        | Q::CreateXRecord { .. } | Q::UpdateXRecord { .. } | Q::UpdateXRecords { .. } | Q::DeleteXRecord { .. }
        | Q::SetGeoLocation { .. } | Q::RemoveGeoLocation | Q::AddLayer { .. } | Q::ModifyLayer { .. }
        | Q::TableOperation { .. } | Q::RunCommand { .. } => SentTwice::AnswerTellsItWasDone,
        Q::BeginUndoGroup { .. } => SentTwice::MovesTheUndoGroup { open: true },
        Q::EndUndoGroup => SentTwice::MovesTheUndoGroup { open: false },
        Q::ExecuteCommand { .. } | Q::PushUndo { .. } | Q::StartInteractive { .. } | Q::ShowDialog { .. } | Q::TogglePanel { .. } | Q::OpInvoke { .. }
        | Q::SolidOperation { .. } | Q::SetReferenceOnly { .. } | Q::GripDrag { .. } | Q::SetPluginGrips { .. } | Q::SetPluginGripsRef { .. }
        | Q::SetPluginGripsBased { .. } | Q::CreateConstraint { .. } | Q::StageParametricChain { .. } | Q::RegisterPluginClass { .. }
        | Q::StagePluginClassInstance { .. } | Q::RegisterQuadPanels { .. } | Q::UnregisterQuadPanels { .. } | Q::PanelSurfacePublish { .. }
        | Q::PanelSurfacePatch { .. } | Q::PanelSurfacePage { .. } | Q::PanelSurfaceTablePatch { .. }
        | Q::RegisterCommandName { .. } | Q::UnregisterCommandName { .. } => SentTwice::MayDoubleWork,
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

#[derive(Default)]
pub(super) struct Asking {
    reached_after: AtomicU64,
    undo_group: Mutex<Option<String>>,
}

impl Asking {
    pub(super) fn ask(&self, sender: &dyn PluginRequestSender, req: PluginRequest) -> Result<PluginResponse, PluginRequestError> {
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
                if !asks_to_send_again(&answer) {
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
        Ok(COMMANDS_OPEN.load(SeqCst) == 0 && self.reaches_the_drawing(sender)?)
    }

    pub(super) fn post(&self, sender: &dyn PluginRequestSender, req: PluginRequest) -> Result<(), PluginRequestError> {
        self.keep_in_the_undo_group(sender, &req)?;
        sender.post(req)
    }

    fn keep_in_the_undo_group(&self, sender: &dyn PluginRequestSender, req: &PluginRequest) -> Result<(), PluginRequestError> {
        let mut group = self.undo_group.lock().unwrap_or_else(|e| e.into_inner());
        match (when_sent_twice(req), req) {
            (_, PluginRequest::BeginUndoGroup { label }) => *group = Some(label.clone()),
            (_, PluginRequest::EndUndoGroup) => *group = None,
            (SentTwice::AnswerTellsItWasDone, _) => {
                if let Some(label) = group.clone() {
                    drop(group);
                    sender.post(PluginRequest::BeginUndoGroup { label })?;
                }
            }
            _ => {}
        }
        Ok(())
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
    Ok((COMMANDS_OPEN.load(SeqCst) == 0 || drawing_answers(sender)?) && STEPS.load(SeqCst) == steps)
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
