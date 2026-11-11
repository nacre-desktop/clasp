/* SPDX-License-Identifier: GPL-3.0-only
 * Disposable CI container fixture. Never installed on a host. */
#include <security/pam_modules.h>
#include <security/pam_appl.h>
#include <stdlib.h>
#include <string.h>

PAM_EXTERN int pam_sm_authenticate(pam_handle_t *pamh, int flags, int argc, const char **argv) {
    (void)flags;
    const struct pam_conv *conv = NULL;
    if (pam_get_item(pamh, PAM_CONV, (const void **)&conv) != PAM_SUCCESS || !conv) return PAM_AUTH_ERR;
    const struct pam_message messages[] = {
        {PAM_TEXT_INFO, "Container conversation fixture"},
        {PAM_PROMPT_ECHO_OFF, "First response"},
        {PAM_ERROR_MSG, "Container error-style fixture"},
        {PAM_PROMPT_ECHO_ON, "Second response"},
    };
    const struct pam_message *pointers[] = {&messages[0], &messages[1], &messages[2], &messages[3]};
    struct pam_response *responses = NULL;
    if (conv->conv(4, pointers, &responses, conv->appdata_ptr) != PAM_SUCCESS || !responses) return PAM_AUTH_ERR;
    int valid = responses[1].resp && responses[3].resp &&
        strcmp(responses[1].resp, "clasp-test-only") == 0 && strcmp(responses[3].resp, "clasp-test-only") == 0;
    for (size_t i = 0; i < 4; i++) {
        if (responses[i].resp) { explicit_bzero(responses[i].resp, strlen(responses[i].resp)); free(responses[i].resp); }
    }
    free(responses);
    if (valid && argc > 0 && strcmp(argv[0], "change-user") == 0) {
        return pam_set_item(pamh, PAM_USER, "clasp-other");
    }
    return valid ? PAM_SUCCESS : PAM_AUTH_ERR;
}
PAM_EXTERN int pam_sm_acct_mgmt(pam_handle_t *pamh, int flags, int argc, const char **argv) {
    (void)flags;
    if (argc > 0 && strcmp(argv[0], "change-user") == 0) {
        return pam_set_item(pamh, PAM_USER, "clasp-other");
    }
    return PAM_SUCCESS;
}
PAM_EXTERN int pam_sm_setcred(pam_handle_t *pamh, int flags, int argc, const char **argv) {
    (void)pamh; (void)flags; (void)argc; (void)argv; return PAM_SUCCESS;
}
