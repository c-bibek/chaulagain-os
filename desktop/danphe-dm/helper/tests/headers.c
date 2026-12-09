// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

/* What libpam's headers say about the values and structures the helper's
 * hand-written bindings use (src/pam.rs). Its output with Debian 13's
 * headers is headers.expected; the tests compare both with the bindings. */
#include <stddef.h>
#include <stdio.h>
#include <security/pam_appl.h>

#define C(name) printf("const.%s %lld\n", #name, (long long)(name))
#define O(T, f) printf("%s.%s %zu\n", #T, #f, offsetof(struct T, f))
#define S(T) printf("sizeof.%s %zu\n", #T, sizeof(struct T))

int main(void)
{
    C(PAM_SUCCESS);
    C(PAM_BUF_ERR);
    C(PAM_NEW_AUTHTOK_REQD);
    C(PAM_SESSION_ERR);
    C(PAM_CONV_ERR);
    C(PAM_ESTABLISH_CRED);
    C(PAM_DELETE_CRED);
    C(PAM_CHANGE_EXPIRED_AUTHTOK);
    C(PAM_USER);
    C(PAM_TTY);
    C(PAM_PROMPT_ECHO_OFF);
    C(PAM_PROMPT_ECHO_ON);
    C(PAM_ERROR_MSG);
    C(PAM_TEXT_INFO);
    C(PAM_MAX_NUM_MSG);
    O(pam_message, msg_style);
    O(pam_message, msg);
    O(pam_response, resp);
    O(pam_response, resp_retcode);
    O(pam_conv, conv);
    O(pam_conv, appdata_ptr);
    S(pam_message);
    S(pam_response);
    S(pam_conv);
    return 0;
}
