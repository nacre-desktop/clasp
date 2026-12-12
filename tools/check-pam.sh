#!/usr/bin/env bash
# CI CONTAINER ONLY: creates a disposable account and PAM service in the container.
set -euo pipefail
test "$(id -u)" = 0
test -f /.dockerenv
test ! -e /etc/pam.d/clasp-lock
nice -n 10 useradd --create-home clasp-test
trap 'rm -f /etc/pam.d/clasp-lock /tmp/clasp-pam-conversation.so; userdel -r clasp-test >/dev/null 2>&1 || true' EXIT
printf '%s\n' 'clasp-test:clasp-test-only' | nice -n 10 chpasswd
test_binary=$(nice -n 10 cargo test --workspace --locked -j2 --no-run --message-format=json | python3 -c 'import json,sys; lines=sys.stdin.read().splitlines(); print(next(x["executable"] for l in lines if (x:=json.loads(l)).get("executable") and x.get("profile",{}).get("test")))')
install -m 0644 packaging/arch/clasp-lock.pam /etc/pam.d/clasp-lock
nice -n 10 runuser -u clasp-test -- env CLASP_CONTAINER_PAM_TEST=1 "$test_binary" real_pam_correct_and_incorrect_password --ignored --nocapture
nice -n 10 cc -shared -fPIC -Wall -Wextra -Werror tools/pam-conversation.c -lpam -o /tmp/clasp-pam-conversation.so
printf '%s\n' 'auth required /tmp/clasp-pam-conversation.so' 'account required /tmp/clasp-pam-conversation.so' > /etc/pam.d/clasp-lock
nice -n 10 runuser -u clasp-test -- env CLASP_CONTAINER_PAM_TEST=1 "$test_binary" real_pam_multiple_prompts --ignored --nocapture
printf '%s\n' 'auth required /tmp/clasp-pam-conversation.so change-user' 'account required /tmp/clasp-pam-conversation.so' > /etc/pam.d/clasp-lock
nice -n 10 runuser -u clasp-test -- env CLASP_CONTAINER_PAM_TEST=1 "$test_binary" real_pam_identity_change_is_denied --ignored --nocapture
printf '%s\n' 'auth required /tmp/clasp-pam-conversation.so' 'account required /tmp/clasp-pam-conversation.so change-user' > /etc/pam.d/clasp-lock
nice -n 10 runuser -u clasp-test -- env CLASP_CONTAINER_PAM_TEST=1 "$test_binary" real_pam_identity_change_is_denied --ignored --nocapture
rm /etc/pam.d/clasp-lock
nice -n 10 runuser -u clasp-test -- env CLASP_CONTAINER_PAM_TEST=1 "$test_binary" real_pam_missing_policy_is_refused --ignored --nocapture
nice -n 10 passwd -d clasp-test
nice -n 10 runuser -u clasp-test -- env CLASP_CONTAINER_PAM_TEST=1 "$test_binary" real_account_without_a_password_is_detected --ignored --nocapture
