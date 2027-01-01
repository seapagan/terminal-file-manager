#!/bin/sh
set -eu

sh /fixture/layout.sh /tmp/tfm-home
file=/tmp/tfm-home/suite/staging/transfers/attributes-file
printf 'mode target\000\377\r\n' > "$file"
chmod 640 "$file"
cp /fixture/host /tmp/tfm-host
chmod 600 /tmp/tfm-host
sftpgo --version
export SFTPGO_SFTPD__HOST_KEYS=/tmp/tfm-host
export SFTPGO_HTTPD__BINDINGS__0__PORT=0
exec sftpgo serve --loaddata-from /fixture/users.json
