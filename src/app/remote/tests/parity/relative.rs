use super::*;

fn request_base(c: &mut Controller, choice: KeyEvent) -> crate::path_copy::BaseRequest {
    press(c, "y");
    let geometry = ui::geometry(&c.app, AREA);
    assert!(
        c.handle(Event::Key(choice), &geometry, Default::default())
            .is_empty()
    );
    c.path_base_request.take().unwrap()
}

#[test]
fn ssh_other_base_checks_the_raw_directory_and_keeps_local_and_opposite_bases() {
    let mut app = clipboard_app();
    let endpoint = app.panes[1].ssh_endpoint().unwrap().clone();
    let base = b"/other-\xfe";
    app.install_remote_rows(0, base.as_slice().into(), Vec::new());
    app.identify_sftp(0, endpoint, ssh_identity());
    let local_base = app.relative_path_base.clone();
    let mut c = controller(app);
    let other = KeyEvent::new(KeyCode::Char('S'), KeyModifiers::SHIFT);
    for stale in [true, false] {
        let request = request_base(&mut c, other);
        assert_eq!(request.sftp_validation_pane(), Some(1));
        let validated = request
            .prepare_checked(
                |_| panic!("remote base reached native inspection"),
                |path| {
                    assert_eq!(path, base);
                    Ok(())
                },
            )
            .unwrap();
        if stale {
            c.app.panes[0].context += 1;
            assert!(validated.apply(&mut c.app).unwrap_err().contains("changed"));
            assert_eq!(
                c.app.panes[1].sftp_relative_base().unwrap().as_bytes(),
                REMOTE_PATH
            );
        } else {
            validated.apply(&mut c.app).unwrap();
            assert_eq!(
                c.app.panes[1].sftp_relative_base().unwrap().as_bytes(),
                base
            );
        }
    }
    assert_eq!(c.app.relative_path_base, local_base);
    assert_eq!(
        c.app.panes[0].sftp_relative_base().unwrap().as_bytes(),
        base
    );
}

#[test]
fn ssh_other_base_rejects_incompatible_filesystem_contexts() {
    let mut app = clipboard_app();
    let endpoint = app.panes[1].ssh_endpoint().unwrap().clone();
    assert!(!app.panes[1].shares_sftp_context(&app.panes[0]));
    assert_other_base_requires_ssh(&app);
    app.install_remote_rows(0, "/other".into(), Vec::new());
    assert!(!app.panes[1].shares_sftp_context(&app.panes[0]));
    reject_incompatible_bases(&mut app, endpoint);
    let mut c = controller(app);
    press(&mut c, "y");
    assert!(
        c.app
            .footer_workflow
            .as_ref()
            .unwrap()
            .stage()
            .choices
            .iter()
            .any(|choice| { choice.id == "opposite-base" && choice.disabled.is_some() })
    );
}

fn assert_other_base_requires_ssh(app: &App) {
    let flow = crate::path_copy::open(
        app,
        crate::workflow::Input::Click(crate::workflow::Target::Choice("path-copy")),
    )
    .unwrap();
    assert!(flow.stage().choices.iter().any(|choice| {
        choice.id == "opposite-base"
            && choice.disabled.as_deref()
                == Some("Other base requires an SSH directory in the other pane")
    }));
}

fn reject_incompatible_bases(app: &mut App, endpoint: crate::ssh::endpoint::Endpoint) {
    let different_key = russh::keys::PublicKey::from_openssh(
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    )
    .unwrap()
    .fingerprint(russh::keys::HashAlg::Sha256);
    for (other, identity) in [
        (
            crate::ssh::endpoint::Endpoint::parse("user@domain@[::1]:22").unwrap(),
            ssh_identity(),
        ),
        (
            endpoint.clone(),
            crate::ssh::FilesystemIdentity {
                host_key: different_key,
                ..ssh_identity()
            },
        ),
        (
            endpoint,
            crate::ssh::FilesystemIdentity {
                authentication: crate::ssh::Authentication::Key(different_key),
                ..ssh_identity()
            },
        ),
    ] {
        app.identify_sftp(0, other, identity);
        assert!(!app.panes[1].shares_sftp_context(&app.panes[0]));
    }
}

#[test]
fn ssh_relative_copy_validates_the_base_and_suggests_url_for_raw_output() {
    let mut c = controller(clipboard_app());
    c.app.panes[1].select_all();
    for denied in [true, false] {
        press(&mut c, "ymr");
        let request = c.path_copy_request.take().unwrap();
        let error = request
            .prepare_checked(
                |_| panic!("remote copy reached native inspection"),
                |path| {
                    assert_eq!(path, REMOTE_PATH);
                    if denied {
                        Err("Permission denied.".into())
                    } else {
                        Ok(())
                    }
                },
            )
            .unwrap_err()
            .message();
        assert!(error.contains(if denied {
            "Permission denied. Choose"
        } else {
            "Choose u (SFTP URL)"
        }));
        assert_eq!(
            c.app.panes[1].sftp_relative_base().unwrap().as_bytes(),
            REMOTE_PATH
        );
    }
}

#[test]
fn ssh_relative_copy_strips_the_unchanged_raw_prefix() {
    let mut c = controller(clipboard_app());
    c.app.panes[1].focus_row(2);
    press(&mut c, "yhr");
    let output = c.path_copy_request.take().unwrap().prepare_checked(
        |_| panic!("remote copy reached native inspection"),
        |path| {
            assert_eq!(path, REMOTE_PATH);
            Ok(())
        },
    );
    assert_eq!(output.unwrap(), "b.txt");
}
