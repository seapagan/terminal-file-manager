use super::{fixture, write_config};
use crate::{
    owner::windows::{check_private_key, check_ssh_config},
    ssh::dialog::Auth,
};
use std::{fs, io, path::Path, process::Command};

fn powershell(script: &str) -> Command {
    let mut command = Command::new("powershell.exe");
    command.args(["-NoProfile", "-NonInteractive", "-Command", script]);
    command
}

fn run(command: &mut Command) {
    let result = command.output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

pub(super) fn set_acl(path: &Path, untrusted_access: &str, set_user_owner: bool) {
    let script = "
        $ErrorActionPreference = 'Stop'
        $sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
        $acl = Get-Acl -LiteralPath $env:TFM_ACL_FIXTURE
        $sddl = \"D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FA;;;${sid})\"
        if ($env:TFM_ACL_ACCESS) { $sddl += \"(A;;$($env:TFM_ACL_ACCESS);;;WD)\" }
        $acl.SetSecurityDescriptorSddlForm($sddl, [Security.AccessControl.AccessControlSections]::Access)
        if ($env:TFM_ACL_SET_OWNER -eq 'true') {
            $acl.SetOwner([Security.Principal.SecurityIdentifier]::new($sid))
        }
        [IO.File]::SetAccessControl($env:TFM_ACL_FIXTURE, $acl)
    ";
    run(powershell(script)
        .env("TFM_ACL_FIXTURE", path)
        .env("TFM_ACL_ACCESS", untrusted_access)
        .env("TFM_ACL_SET_OWNER", set_user_owner.to_string()));
}

#[test]
fn private_key_permissions_follow_the_opened_file() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("identity");
    fs::write(&path, "key").unwrap();
    set_acl(&path, "FR", true);
    let opened = fs::File::open(&path).unwrap();
    check_ssh_config(&opened, true).unwrap();
    assert_eq!(
        check_private_key(&opened).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    fs::rename(&path, root.path().join("old-identity")).unwrap();
    fs::write(&path, "key").unwrap();
    set_acl(&path, "", true);
    check_private_key(&fs::File::open(&path).unwrap()).unwrap();
    assert_eq!(
        check_private_key(&opened).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
}

#[test]
fn validates_both_config_and_include_through_a_junction() {
    let (root, config) = fixture("Include linked/target.conf\n");
    let ssh = root.path().join(".ssh");
    let config_path = ssh.join("config");
    let real = root.path().join("real");
    fs::create_dir(&real).unwrap();
    let target = real.join("target.conf");
    write_config(&target, "Host sample\n HostName example.net\n").unwrap();
    run(powershell(
        "$ErrorActionPreference = 'Stop'; New-Item -ItemType Junction -Path \
         $env:TFM_ACL_LINK -Target $env:TFM_ACL_TARGET | Out-Null",
    )
    .env("TFM_ACL_LINK", ssh.join("linked"))
    .env("TFM_ACL_TARGET", &real));
    set_acl(&config_path, "FR", false);
    set_acl(&target, "FR", false);
    assert_eq!(config.aliases().unwrap().aliases, ["sample"]);

    for (path, name) in [(&target, "target.conf"), (&config_path, "config")] {
        set_acl(path, "FW", false);
        let error = config.resolve_route("sample", &Auth::Agent).err().unwrap();
        let message = error.to_string();
        assert!(message.contains(name), "{message}");
        assert!(message.contains("write permissions"), "{message}");
        set_acl(path, "FR", false);
    }
}

#[test]
fn validates_the_opened_file_even_after_its_name_is_reused() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("config");
    fs::write(&path, "").unwrap();
    set_acl(&path, "FW", false);
    let opened = fs::File::open(&path).unwrap();
    fs::rename(&path, root.path().join("old-config")).unwrap();
    fs::write(&path, "").unwrap();
    set_acl(&path, "FR", false);
    check_ssh_config(&fs::File::open(&path).unwrap(), true).unwrap();
    let error = check_ssh_config(&opened, true).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert!(error.to_string().contains("write permissions"), "{error}");
}

#[test]
fn a_user_owned_config_is_not_trusted_as_system_configuration() {
    let user = powershell("[Security.Principal.WindowsIdentity]::GetCurrent().User.Value")
        .output()
        .unwrap();
    assert!(user.status.success());
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("ssh_config");
    fs::write(&path, "").unwrap();
    set_acl(&path, "FR", true);
    let file = fs::File::open(&path).unwrap();
    check_ssh_config(&file, true).unwrap();
    let system_check = check_ssh_config(&file, false);
    if String::from_utf8_lossy(&user.stdout).trim() == "S-1-5-18" {
        system_check.unwrap();
    } else {
        assert!(system_check.unwrap_err().to_string().contains("owner"));
    }
}
