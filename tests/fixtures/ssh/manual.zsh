PROMPT="%B%F{cyan}TFM fixture%f%b %F{yellow}:${TFM_MFA_PORT}%f %F{blue}%~%f %F{green}❯%f "
HISTFILE=$ZDOTDIR/.zsh_history
HISTSIZE=1000
SAVEHIST=1000
setopt INC_APPEND_HISTORY

bindkey -e
bindkey $'\e[A' up-line-or-history
bindkey $'\e[B' down-line-or-history
bindkey $'\eOA' up-line-or-history
bindkey $'\eOB' down-line-or-history
autoload -Uz compinit
compinit -i -D

_fixture_sftp() { command sftp -F "$TFM_MFA_DIR/ssh_config" "$@"; }
sftp-key() {
    _fixture_sftp -o IdentityAgent=none -o PreferredAuthentications=publickey \
        -i "$TFM_MFA_DIR/client" ordinary
}
sftp-encrypted() {
    _fixture_sftp -o IdentityAgent=none -o PreferredAuthentications=publickey \
        -i "$TFM_MFA_DIR/encrypted" ordinary
}
sftp-agent() { _fixture_sftp -o PreferredAuthentications=publickey ordinary; }
sftp-password() { _fixture_sftp -o PreferredAuthentications=password ordinary; }
sftp-challenge() { _fixture_sftp -o PreferredAuthentications=keyboard-interactive challenge; }
sftp-mfa-key() {
    _fixture_sftp -o IdentityAgent=none -o PreferredAuthentications=publickey,keyboard-interactive \
        -i "$TFM_MFA_DIR/client" mfa
}
sftp-mfa-agent() { _fixture_sftp -o PreferredAuthentications=publickey,keyboard-interactive mfa; }

totp() { docker exec -i "$TFM_MFA_CONTAINER" oathtool --totp --base32 - < "$TFM_MFA_DIR/enroll"; }
tfm() { command cargo run --locked --manifest-path "$TFM_MFA_MANIFEST" --bin tfm -- "$@"; }

_fixture_default_key() (
    local key=$1
    shift
    export HOME="$TFM_MFA_DIR/$key-home"
    mkdir -p "$HOME/.ssh" &&
        cp "$TFM_MFA_DIR/.ssh/known_hosts" "$HOME/.ssh/" &&
        cp "$TFM_MFA_DIR/$key" "$HOME/.ssh/id_ed25519" || return
    unset SSH_AUTH_SOCK SSH_AGENT_PID
    tfm "$@"
)
tfm-plain() { _fixture_default_key client "$@"; }
tfm-encrypted() { _fixture_default_key encrypted "$@"; }

help() {
    print -P '\n%B%F{cyan}TFM SSH/MFA fixture%f%b'
    printf '  %s@127.0.0.1:%s\n' ordinary "$TFM_MFA_PORT" challenge "$TFM_MFA_PORT" mfa "$TFM_MFA_PORT"
    printf '\n  Password          %s\n  Key passphrase    %s\n  TOTP seed         %s\n  Plain key         %s/client\n' \
        "$(<"$TFM_MFA_DIR/password")" "$(<"$TFM_MFA_DIR/passphrase")" \
        "$(<"$TFM_MFA_DIR/enroll")" "$TFM_MFA_DIR"
    cat <<'COMMANDS'

  sftp-key        Plain private key
  sftp-encrypted  Encrypted private key
  sftp-agent      Fixture SSH agent
  sftp-password   Password
  sftp-challenge  Keyboard-interactive
  sftp-mfa-key    Key + TOTP
  sftp-mfa-agent  Agent + TOTP

  tfm             Launch TFM
  tfm-plain       Test the plain default key with the agent disconnected
  tfm-encrypted   Test the encrypted default key with the agent disconnected
  totp            Print the current code

  help            Show this summary
  exit            Clean up the fixture

COMMANDS
}

help
