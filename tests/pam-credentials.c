// Test-only PAM module. Record the credential calls made before and after a denied session.
#include <security/pam_modules.h>
#include <stdio.h>

PAM_EXTERN int pam_sm_setcred(pam_handle_t *pamh, int flags, int argc, const char **argv) {
    FILE *log = fopen("/run/yon-credentials", "a");
    if (!log) return PAM_SYSTEM_ERR;
    if (flags & PAM_ESTABLISH_CRED) fputs("establish\n", log);
    if (flags & PAM_DELETE_CRED) fputs("delete\n", log);
    return fclose(log) == 0 ? PAM_SUCCESS : PAM_SYSTEM_ERR;
}

PAM_EXTERN int pam_sm_authenticate(pam_handle_t *pamh, int flags, int argc, const char **argv) {
    return PAM_AUTH_ERR;
}
