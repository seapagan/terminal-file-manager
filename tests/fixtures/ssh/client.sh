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
    printf '{"version":16,"users":[{"id":1,"status":1,"username":"tfm","password":"%s","home_dir":"/tmp/tfm-home","public_keys":["%s","%s"],"permissions":{"/":["list","download"]}}]}\n' \
        "$(cat "$seed/password")" "$(cat "$root/client.pub")" "$(cat "$root/encrypted.pub")" > "$seed/users.json"
    chmod 644 "$seed"/{password,host,authorized_keys,users.json,layout.sh,sftpgo.sh}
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

run_contract() {
    local missing=0
    if [[ "$1" == asyncssh ]]; then missing=1; fi
    export TFM_SSH_INTEROP_HOST=server TFM_SSH_INTEROP_PORT=2022 TFM_SSH_INTEROP_ROOT="$root"
    export TFM_SSH_INTEROP_MISSING_METADATA="$missing" TFM_SSH_INTEROP_CLIENT=/opt/tfm-ssh/tfm
    TFM_SSH_INTEROP_PASSPHRASE=$(cat "$root/passphrase")
    export TFM_SSH_INTEROP_PASSPHRASE
    wait_for_ssh 2022
    timeout -k 5s 90s /opt/tfm-ssh/contract interoperability:: --ignored --test-threads=1
    if [[ "$1" == debian ]]; then
        wait_for_ssh 2023
        TFM_SSH_INTEROP_PORT=2023 \
            timeout -k 5s 30s /opt/tfm-ssh/contract --ignored --exact openssh_mfa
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

manual_info() {
    if [[ ! -s "$root/enroll" ]]; then
        echo 'The manual SSH fixture is still starting.' >&2
        return 1
    fi
    printf '\nTFM SSH/MFA fixture\n\n  Inside Docker\n'
    printf '    %s@127.0.0.1:2022\n' ordinary challenge mfa
    printf '\n  Native loopback port    %s (same accounts on 127.0.0.1)\n' "$1"
    printf '  Keys inside Docker     %s/client and %s/encrypted\n' "$root" "$root"
    printf '  Password               %s\n  Key passphrase         %s\n  TOTP seed              %s\n  Current TOTP           %s\n' \
        "$(cat "$seed/password")" "$(cat "$root/passphrase")" "$(cat "$root/enroll")" "$(totp)"
    printf '  Use tfm-test for either the fixture password or the key passphrase.\n'
    cat <<'COMMANDS'

  TFM testing commands in the fixture shell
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
    totp            Print the current code
    totp-qr         Show the authenticator enrolment QR code
    help            Show this summary
    exit            Clean up the fixture
  From the host, use manual.sh totp-qr or run.ps1 manual totp-qr.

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
COMMANDS
}

manual_shell() {
    wait_for_ssh 2022 127.0.0.1
    known_host "$HOME" 2022
    {
        for account in ordinary challenge mfa; do
            printf 'Host %s\n  User %s\n' "$account" "$account"
        done
        printf 'Host *\n  HostName 127.0.0.1\n  Port 2022\n'
        printf '  IdentityFile "%s/client.pub"\n  IdentitiesOnly yes\n' "$root"
        printf '  UserKnownHostsFile "%s/.ssh/known_hosts"\n' "$HOME"
        printf '  GlobalKnownHostsFile /dev/null\n  StrictHostKeyChecking yes\n'
    } > "$root/ssh_config"
    cp /opt/tfm-ssh/manual.zsh "$HOME/.zshrc"
    export TFM_MFA_DIR="$root" TFM_MFA_PORT=2022 TFM_MFA_HOST_PORT="$1" ZDOTDIR="$HOME"
    cd "$HOME"
    exec ssh-agent -a "$SSH_AUTH_SOCK" sh -c "ssh-add \"\$1\" && exec zsh -d -i" sh "$root/client"
}

native_profile() {
    wait_for_ssh 2022 127.0.0.1
    local profile="$root/native"
    known_host "$profile" "$1"
    cp "$root/client" "$root/encrypted" "$profile/"
    for account in ordinary challenge mfa; do
        printf 'Host %s\n  User %s\n' "$account" "$account"
    done > "$profile/.ssh/config"
    printf 'Host ordinary challenge mfa\n  HostName 127.0.0.1\n  Port %s\n' "$1" >> "$profile/.ssh/config"
    printf '  IdentityAgent none\n  IdentitiesOnly yes\n  IdentityFile ~/client\n  UserKnownHostsFile ~/.ssh/known_hosts\n  GlobalKnownHostsFile none\n  StrictHostKeyChecking yes\n' >> "$profile/.ssh/config"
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
    run) run_contract "$2" ;;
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
