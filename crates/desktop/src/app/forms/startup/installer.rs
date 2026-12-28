//! Only change the EXE installer's logon trigger. The task must remain runnable
//! on demand when the desktop or CLI needs to reconnect to a stopped daemon.
use super::{Action, State, action};
use anyhow::{Result, ensure};
use std::{ffi::OsString, os::windows::ffi::OsStringExt, path::Path};
use windows::{
    Win32::{
        Foundation::VARIANT_BOOL,
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize,
            },
            TaskScheduler::{
                IExecAction, ILogonTrigger, ITaskDefinition, ITaskService, ITrigger,
                TASK_LOGON_INTERACTIVE_TOKEN, TASK_UPDATE, TaskScheduler,
            },
            Variant::VARIANT,
        },
    },
    core::{BSTR, Interface},
};

pub(super) fn update(launcher: &Path, requested: Option<bool>) -> Result<State> {
    with_scheduler(|service| {
        let name = BSTR::from(peglane_cli::windows_daemon_task_name()?);
        let empty = VARIANT::default();
        // SAFETY: Only update a verified task on the local scheduler. Use the
        // current interactive user and leave the task runnable on demand.
        unsafe {
            let folder = service.GetFolder(&BSTR::from("\\"))?;
            let task = folder.GetTask(&name)?;
            ensure!(task.Enabled()?.as_bool(), "Task disabled in Task Scheduler");
            let definition = task.Definition()?;
            let trigger = logon_trigger(&definition, launcher)?;
            let state = trigger_state(&trigger)?;
            let enabled = match action(state, requested) {
                Action::Read => return Ok(state),
                Action::Enable => true,
                Action::Disable => false,
            };
            trigger.SetEnabled(enabled.into())?;
            let saved = folder.RegisterTaskDefinition(
                &name,
                &definition,
                TASK_UPDATE.0,
                &empty,
                &empty,
                TASK_LOGON_INTERACTIVE_TOKEN,
                &empty,
            )?;
            trigger_state(&logon_trigger(&saved.Definition()?, launcher)?)
        }
    })
}

fn with_scheduler<T>(f: impl FnOnce(&ITaskService) -> Result<T>) -> Result<T> {
    // SAFETY: All interfaces are created and dropped on this worker before
    // balancing its successful COM initialization, including on error.
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            // SAFETY: Constructed only after successful initialization on this thread.
            unsafe { CoUninitialize() };
        }
    }
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let _apartment = Apartment;
        let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        let empty = VARIANT::default();
        service.Connect(&empty, &empty, &empty, &empty)?;
        f(&service)
    }
}

fn trigger_state(trigger: &ITrigger) -> Result<State> {
    let mut enabled = VARIANT_BOOL::default();
    // SAFETY: The out parameter is valid for the duration of the call.
    unsafe { trigger.Enabled(&mut enabled)? };
    Ok(if enabled.as_bool() {
        State::Enabled
    } else {
        State::Disabled
    })
}

fn logon_trigger(definition: &ITaskDefinition, launcher: &Path) -> Result<ITrigger> {
    // SAFETY: All output buffers are initialized. Both collections are one-based.
    unsafe {
        let actions = definition.Actions()?;
        let triggers = definition.Triggers()?;
        let (mut commands, mut events) = (0, 0);
        actions.Count(&mut commands)?;
        triggers.Count(&mut events)?;
        ensure!(commands == 1 && events == 1, "Unexpected task definition");
        let command: IExecAction = actions.get_Item(1)?.cast()?;
        let (mut path, mut args, mut cwd) = (BSTR::new(), BSTR::new(), BSTR::new());
        command.Path(&mut path)?;
        command.Arguments(&mut args)?;
        command.WorkingDirectory(&mut cwd)?;
        ensure!(
            Path::new(&OsString::from_wide(&path)) == launcher && args.is_empty() && cwd.is_empty(),
            "Unexpected logon action"
        );
        let trigger = triggers.get_Item(1)?;
        trigger.cast::<ILogonTrigger>()?;
        Ok(trigger)
    }
}

#[test]
fn only_change_a_single_logon_trigger_for_the_installed_launcher() -> Result<()> {
    use windows::Win32::System::TaskScheduler::{TASK_ACTION_EXEC, TASK_TRIGGER_LOGON};

    with_scheduler(|service| {
        let launcher = r"C:\Example\peglane-launcher.exe";
        // SAFETY: The definition only exists in memory. Never register a task here.
        unsafe {
            let definition = service.NewTask(0)?;
            let command: IExecAction = definition.Actions()?.Create(TASK_ACTION_EXEC)?.cast()?;
            command.SetPath(&BSTR::from(launcher))?;
            definition.Triggers()?.Create(TASK_TRIGGER_LOGON)?;
            let trigger = logon_trigger(&definition, Path::new(launcher))?;
            for enabled in [false, true] {
                trigger.SetEnabled(enabled.into())?;
                assert_eq!(trigger_state(&trigger)? == State::Enabled, enabled);
            }
            assert!(
                logon_trigger(&definition, Path::new(r"C:\Other\peglane-launcher.exe")).is_err()
            );
            command.SetArguments(&BSTR::from("other"))?;
            assert!(logon_trigger(&definition, Path::new(launcher)).is_err());
            command.SetArguments(&BSTR::new())?;
            definition.Triggers()?.Create(TASK_TRIGGER_LOGON)?;
            assert!(logon_trigger(&definition, Path::new(launcher)).is_err());
        }
        Ok(())
    })
}
