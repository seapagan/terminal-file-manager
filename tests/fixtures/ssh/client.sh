#!/bin/bash
set -euo pipefail
umask 077

root=/tmp/tfm-ssh
seed=/fixture
export HOME="$root/local" SSH_AUTH_SOCK="$root/agent"
unset SSH_AGENT_PID SSH_ASKPASS SSH_ASKPASS_REQUIRE

prepare_keys() {
    local password=$1 passphrase=$2
    mkdir -p "$HOME" "$root"
    ln -s "$seed" "$root/fixture"
    touch "$HOME/local-marker"
    printf '%s' "$passphrase" > "$root/passphrase"
    printf '%s' "$password" > "$seed/password"
    ssh-keygen -q -t ed25519 -C '' -N '' -f "$seed/host"
    ssh-keygen -q -t ed25519 -C '' -N '' -f "$seed/jump-mfa"
    ssh-keygen -q -t ed25519 -C '' -N '' -f "$seed/jump-entry"
    ssh-keygen -q -t ed25519 -C '' -N '' -f "$seed/jump-target"
    ssh-keygen -q -t rsa -b 3072 -C '' -N '' -f "$root/client"
    ssh-keygen -q -t ed25519 -C '' -N "$passphrase" -f "$root/encrypted"
    ssh-keygen -q -t ed25519 -C '' -N '' -f "$root/wrong"
    cat "$root/client.pub" "$root/encrypted.pub" > "$seed/authorized_keys"
}
prepare() {
    local password passphrase
    passphrase=$(od -An -N16 -tx1 /dev/urandom | tr -d ' \n')
    password=$(od -An -N16 -tx1 /dev/urandom | tr -d ' \n')
    prepare_keys "$password" "$passphrase"
    chmod 755 "$seed"
    cp /opt/tfm-ssh/{layout,sftpgo}.sh "$seed"
    printf '{"version":16,"users":[{"id":1,"status":1,"username":"tfm","password":"%s","home_dir":"/tmp/tfm-home","public_keys":["%s","%s"],"permissions":{"/":["list","download"],"/suite/staging":["list","download","upload","rename","overwrite"],"/suite/staging/transfers":["list","download","upload","create_dirs","rename","overwrite","delete","chmod","chtimes"]}}]}\n' \
        "$(cat "$seed/password")" "$(cat "$root/client.pub")" "$(cat "$root/encrypted.pub")" > "$seed/users.json"
    chmod 644 "$seed"/{password,host,jump-mfa,jump-entry,authorized_keys,users.json,layout.sh,sftpgo.sh}
    ssh-agent -a "$SSH_AUTH_SOCK" >/dev/null
    ssh-add "$root/client" </dev/null
}

ssh_ready() (
    local banner
    exec 3<> "/dev/tcp/${2:-server}/$1"
    IFS= read -r -t 1 banner <&3 && [[ "$banner" == SSH-2.0-* ]]
)

wait_for_ssh() {
    local deadline=$((SECONDS + 15))
    while (( SECONDS < deadline )); do
        if ssh_ready "$@" 2>/dev/null; then return; fi
        sleep 0.1
    done
    echo "SSH fixture on port $1 did not become ready" >&2
    return 1
}

run_counted_contract() {
    local expected=$1 seconds=$2 result
    shift 2
    result=$(mktemp "$root/contract.XXXXXXXX")
    timeout -k 5s "$seconds" /opt/tfm-ssh/contract "$@" 2>&1 | bash "$0" redact | tee "$result"
    if [[ $(grep -c "^test result: ok\. $expected passed; 0 failed; 0 ignored;" "$result") != 1 ]]; then
        printf 'SSH fixture expected %s successful scenarios for %s\n' "$expected" "$*" >&2
        return 1
    fi
    rm -- "$result"
}

run_trash_contract() {
    export TFM_SSH_INTEROP_HOST=server TFM_SSH_INTEROP_ROOT="$root"
    export TFM_SSH_INTEROP_PORT=2026 TFM_SSH_INTEROP_TRASH_RESTRICTED_PORT=2025
    export TFM_SSH_INTEROP_CLIENT=/opt/tfm-ssh/tfm
    wait_for_ssh 2025
    wait_for_ssh 2026
    run_counted_contract 4 160s --ignored --test-threads=1 --exact \
        interoperability::trash::{writable_home_trash_initializes_and_restores_broken_link,volume_trash_restores_broken_link,restricted_trash_preserves_source,unavailable_volume_preserves_source}
}

run_contract() {
    local missing=0
    if [[ "$1" == asyncssh ]]; then
        missing=1
        export TFM_SSH_INTEROP_RELATIVE_READLINK=0
    fi
    if [[ "$1" == sftpgo* ]]; then
        export TFM_SSH_INTEROP_SFTPGO=1
    fi
    export TFM_SSH_INTEROP_HOST=server TFM_SSH_INTEROP_PORT=2022 TFM_SSH_INTEROP_ROOT="$root"
    export TFM_SSH_INTEROP_MISSING_METADATA="$missing" TFM_SSH_INTEROP_CLIENT=/opt/tfm-ssh/tfm
    TFM_SSH_INTEROP_PASSPHRASE=$(cat "$root/passphrase")
    export TFM_SSH_INTEROP_PASSPHRASE
    wait_for_ssh 2022
    if [[ "$1" == debian ]]; then
        wait_for_ssh 2022 relay
        run_counted_contract 1 55s --ignored --exact interoperability::transfers::explicit_two_server_relay
    fi
    run_counted_contract 8 90s --ignored --test-threads=1 --show-output --exact \
        interoperability::{authentication,browsing,host_identity,listings,recovery} \
        interoperability::primitives::{read_primitives,staging_primitives} \
        interoperability::transfers::local_ssh_moves_round_trip
    case "$1" in
        ubuntu|debian|fedora|almalinux|arch|alpine|opensuse)
            run_counted_contract 1 45s --ignored --exact interoperability::transfers::openssh_uploads_symlinks
            ;;
    esac
    if [[ "$1" == sftpgo-2.8 ]]; then
        run_counted_contract 1 45s --ignored --exact interoperability::mutations::sftpgo_restores_unreadable_file_permissions
    fi
    if [[ "$1" == debian ]]; then
        run_counted_contract 1 45s --ignored --exact interoperability::transfers::same_host_native_routes
        wait_for_ssh 2023
        wait_for_ssh 2024
        wait_for_ssh 2025
        TFM_SSH_INTEROP_PORT=2023 \
            run_counted_contract 1 30s --ignored --exact openssh_mfa
        run_counted_contract 1 45s --ignored --exact openssh_proxyjump
        TFM_SSH_INTEROP_PORT=2025 \
            run_counted_contract 1 45s --ignored --exact interoperability::primitives::extension_free_staging
        TFM_SSH_INTEROP_PORT=2025 TFM_SSH_INTEROP_MUTATION_OBSERVER_PORT=2022 \
            run_counted_contract 1 65s --ignored --exact interoperability::mutations::standalone_mutations
        TFM_SSH_INTEROP_PORT=2025 \
            run_counted_contract 1 45s --ignored --exact interoperability::transfers::openssh_uploads_symlinks
        TFM_SSH_INTEROP_PORT=2025 \
            run_counted_contract 1 45s --ignored --exact interoperability::transfers::same_host_one_slot_stream
        run_trash_contract
    fi
}

manual_server() {
    mkdir -p "$seed"
    prepare_keys tfm-test tfm-test
    exec sh /opt/tfm-ssh/manual-server.sh "$root" "$seed" "$1"
}

totp_qr() {
    printf 'otpauth://totp/TFM%%20fixture:mfa?secret=%s&issuer=TFM%%20fixture&algorithm=SHA1&digits=6&period=30' \
        "$(cat "$root/enroll")" | qrencode -t ANSIUTF8 -m 4
}

totp() { oathtool --totp --base32 - < "$root/enroll"; }

known_host() {
    mkdir -p "$1/.ssh"
    printf '[127.0.0.1]:%s %s\n' "$2" "$(cat "$seed/host.pub")" > "$1/.ssh/known_hosts"
}

manual_profile() {
    local home=$1 port=$2 identity=$3 trust_file=$4
    known_host "$home" "$port"
    printf '[127.0.0.1]:2023 %s\n[127.0.0.1]:2024 %s\n' \
        "$(cat "$seed/jump-mfa.pub")" "$(cat "$seed/jump-target.pub")" >> "$home/.ssh/known_hosts"
    {
        for account in ordinary challenge mfa tools; do
            printf 'Host %s\n  User %s\n' "$account" "$account"
        done
        printf 'Host jump-single jump-multi\n  User ordinary\n  Port 2024\n'
        printf 'Host jump-single\n  ProxyJump jump-entry\nHost jump-multi\n  ProxyJump jump-entry,jump-mfa\n'
        printf 'Host jump-entry\n  User gateway\n  PreferredAuthentications password\n'
        printf 'Host jump-mfa\n  User mfa\n  Port 2023\n'
        printf 'Host *\n  HostName 127.0.0.1\n  Port %s\n' "$port"
        printf '  IdentityFile "%s"\n  IdentitiesOnly yes\n' "$identity"
        printf '  UserKnownHostsFile "%s"\n' "$trust_file"
        printf '  GlobalKnownHostsFile none\n  StrictHostKeyChecking yes\n'
    } > "$home/.ssh/config"
}

manual_info() {
    if [[ ! -s "$root/enroll" ]]; then
        echo 'The manual SSH fixture is still starting.' >&2
        return 1
    fi
    printf '\nTFM SSH/MFA fixture\n\n  Inside Docker\n'
    printf '    %s@127.0.0.1:2022\n' ordinary challenge mfa tools
    printf '\n  Native loopback port    %s (same accounts on 127.0.0.1)\n' "$1"
    printf '  Keys inside Docker     %s/client and %s/encrypted\n' "$root" "$root"
    printf '  Password               %s\n  Key passphrase         %s\n  TOTP seed              %s\n  Current TOTP           %s\n' \
        "$(cat "$seed/password")" "$(cat "$root/passphrase")" "$(cat "$root/enroll")" "$(totp)"
    printf '  Use tfm-test for either the fixture password or the key passphrase.\n'
    cat <<'COMMANDS'

  TFM Launch Commands
  All three launch the same production executable with isolated SSH settings.
    tfm             Fixture agent with the plain RSA key /tmp/tfm-ssh/client.
                    No default keys in /tmp/tfm-ssh/local/.ssh. Automatic
                    uses the agent for ordinary without a prompt. Enter
                    the password for challenge and a TOTP code for mfa.
    tfm-plain       No agent. Automatic discovers the unencrypted RSA key
                    at /tmp/tfm-ssh/client-home/.ssh/id_rsa with no prompt
                    for ordinary.
    tfm-encrypted   No agent. Automatic discovers the encrypted Ed25519 key
                    at /tmp/tfm-ssh/encrypted-home/.ssh/id_ed25519 and
                    asks for the Key passphrase.

  SSH Host Aliases
  Enter these in TFM's SSH host field (Alt+s) when using tfm or a native build.
    ordinary        Key or password. SFTP only. Automatic uses the fixture agent.
    tools           Key or password. Exec available with zoxide and trash-put.
    challenge       Standalone keyboard-interactive password.
    mfa             Key or agent followed by a fresh TOTP.
    jump-single     Password at jump-entry, then key at the destination.
    jump-multi      Password at jump-entry, key and TOTP at jump-mfa,
                    then key at the destination.
    jump-entry      First gateway. Password authentication.
    jump-mfa        Second gateway. Key or agent followed by a TOTP.
                    Docker loopback only. It forwards SSH and has no SFTP.

  Fixture Utilities
    totp            Print the current code
    totp-qr         Show the authenticator enrolment QR code
    help            Show this summary
    exit            Clean up the fixture
  From the host, use manual.sh info or run.ps1 manual info for this summary,
  or replace info with totp-qr to show the QR code.

  OpenSSH Fixture Validation
  These helpers use stock OpenSSH to check the server and its authentication
  independently of TFM. Use them for fixture validation and troubleshooting.
    sftp-key        Plain private key
    sftp-encrypted  Encrypted private key
    sftp-agent      Fixture SSH agent
    sftp-password   Password
    sftp-challenge  Keyboard-interactive
    sftp-mfa-key    Key + TOTP
    sftp-mfa-agent  Agent + TOTP
    sftp-jump-single  Password gateway, then key authentication
    sftp-jump-multi   Password gateway, key + TOTP gateway, then key authentication
COMMANDS
}

manual_shell() {
    wait_for_ssh 2022 127.0.0.1
    wait_for_ssh 2023 127.0.0.1
    wait_for_ssh 2024 127.0.0.1
    manual_profile "$HOME" 2022 "$root/client.pub" "$HOME/.ssh/known_hosts"
    cp "$HOME/.ssh/config" "$root/ssh_config"
    cp /opt/tfm-ssh/manual.zsh "$HOME/.zshrc"
    export TFM_MFA_DIR="$root" TFM_MFA_PORT=2022 TFM_MFA_HOST_PORT="$1" ZDOTDIR="$HOME"
    cd "$HOME"
    exec ssh-agent -a "$SSH_AUTH_SOCK" sh -c "ssh-add \"\$1\" && exec zsh -d -i" sh "$root/client"
}

native_profile() {
    wait_for_ssh 2022 127.0.0.1
    wait_for_ssh 2023 127.0.0.1
    wait_for_ssh 2024 127.0.0.1
    local profile="$root/native"
    manual_profile "$profile" "$1" '%d/client' '%d/.ssh/known_hosts'
    cp "$root/client" "$root/encrypted" "$profile/"
    printf '  IdentityAgent none\n' >> "$profile/.ssh/config"
    manual_info "$1"
}

case "$1" in
    prepare) prepare ;;
    manual-server) manual_server "$2" ;;
    manual-shell) manual_shell "$2" ;;
    manual-info) manual_info "$2" ;;
    native-profile) native_profile "$2" ;;
    totp) totp ;;
    totp-qr) totp_qr ;;
    run) run_contract "$2"; echo "Completed SSH fixture: $2" ;;
    run-trash) run_trash_contract; echo 'Completed SSH fixture: debian-trash' ;;
    redact)
        TFM_FIXTURE_PASSWORD=$(cat "$seed/password") TFM_FIXTURE_PASSPHRASE=$(cat "$root/passphrase") \
            awk '
                /-----BEGIN .*PRIVATE KEY-----/ { key = 1 }
                !key {
                    gsub(ENVIRON["TFM_FIXTURE_PASSWORD"], "[redacted]")
                    gsub(ENVIRON["TFM_FIXTURE_PASSPHRASE"], "[redacted]")
                    print
                }
                /-----END .*PRIVATE KEY-----/ { key = 0 }
            '
        ;;
esac
