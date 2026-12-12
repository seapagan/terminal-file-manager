use super::*;

pub(super) fn check_browser_same_endpoint_snapshot(session: &Session, pool: &crate::workers::Pool) {
    use crate::operations::{OperationPath, QueueTestDriver, SftpRoute};

    let mut app = selected_raw_paths(session);
    app.dual = true;
    app.active = 1;
    let mut c = Controller::new(
        app,
        Bindings::new(&Default::default()).unwrap(),
        Settings::default(),
    );
    browser_key(&mut c, KeyCode::F(6));
    assert!(c.app.transfer.request.is_none());
    browser_key(&mut c, KeyCode::Enter);
    assert!(c.app.transfer.request.is_some());
    // A listing completion after approval cannot replace the approved operands.
    c.app.panes[1].entries.clear();
    c.app.panes[1].visible.clear();

    let mut driver = QueueTestDriver::new();
    crate::browser::operations::submit_with_pool(&mut c, &mut driver.queue, pool);
    let job = &c.app.operations.history[0];
    assert_eq!(
        job.plan.approved_sftp_route().unwrap().0,
        SftpRoute::SameEndpoint
    );
    assert_eq!(job.plan.operands.len(), RAW_NAMES.len());
    for (entry, name) in job.plan.operands.iter().zip(RAW_NAMES) {
        let (_, Some(OperationPath::Sftp(target))) = job.plan.operation_paths(entry).unwrap()
        else {
            panic!("expected frozen remote target");
        };
        assert_eq!(
            target.as_bytes(),
            [b"/destination/".as_slice(), name].concat()
        );
    }
    let id = job.id;
    driver.queue.cancel(id);
    driver.pump();
    assert_eq!(
        finished_record(&mut driver.queue, id).entries.len(),
        RAW_NAMES.len()
    );
}
