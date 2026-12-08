PROMPT="%B%F{cyan}TFM fixture%f%b %F{yellow}:${TFM_MFA_PORT} (host :${TFM_MFA_HOST_PORT})%f %F{blue}%~%f %F{green}❯%f "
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
sftp-jump-single() { _fixture_sftp jump-single; }
sftp-jump-multi() { _fixture_sftp jump-multi; }

totp() { bash /opt/tfm-ssh/client.sh totp; }
totp-qr() { bash /opt/tfm-ssh/client.sh totp-qr; }
tfm() { /opt/tfm-ssh/tfm "$@"; }

_fixture_default_key() (
    local key=$1
    local filename=$2
    shift 2
    export HOME="$TFM_MFA_DIR/$key-home"
    mkdir -p "$HOME/.ssh" &&
        cp "$ZDOTDIR/.ssh/known_hosts" "$HOME/.ssh/" &&
        cp "$TFM_MFA_DIR/$key" "$HOME/.ssh/$filename" || return
    unset SSH_AUTH_SOCK SSH_AGENT_PID
    tfm "$@"
)
tfm-plain() { _fixture_default_key client id_rsa "$@"; }
tfm-encrypted() { _fixture_default_key encrypted id_ed25519 "$@"; }

help() { bash /opt/tfm-ssh/client.sh manual-info "$TFM_MFA_HOST_PORT"; }
help
