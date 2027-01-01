// Use Android's configured resolver, including its VPN and private DNS policy.
#include <android/multinetwork.h>
#include <arpa/nameser.h>
#include <poll.h>
#include <resolv.h>
#include <stdio.h>
#include <strings.h>
#include <time.h>

int main(int argc, char **argv) {
    static const struct { const char *name; int type; } types[] = {
        {"A", ns_t_a}, {"AAAA", ns_t_aaaa}, {"MX", ns_t_mx}, {"TXT", ns_t_txt},
        {"NS", ns_t_ns}, {"CNAME", ns_t_cname}, {"SOA", ns_t_soa}, {"SRV", ns_t_srv},
        {"PTR", ns_t_ptr}, {"CAA", 257}, {"HTTPS", 65}
    };
    int type = 0;
    for (size_t i = 0; i < sizeof(types)/sizeof(types[0]); ++i)
        if (argc == 2 || (argc == 3 && !strcasecmp(argv[2], types[i].name))) {
            type = types[i].type;
            break;
        }
    if (!type || argv[1][0] == '-' || argv[1][0] == '@') {
        puts("dig NAME [A|AAAA|MX|TXT|NS|CNAME|SOA|SRV|PTR|CAA|HTTPS]");
        return 2;
    }
    static unsigned char reply[65535];
    struct timespec start, end;
    clock_gettime(CLOCK_MONOTONIC, &start);
    int len;
    if (__builtin_available(android 29, *)) {
        int fd = android_res_nquery(NETWORK_UNSPECIFIED, argv[1], ns_c_in, type, 0);
        if (fd < 0) {
            fputs("dig: Android could not start the lookup\n", stderr);
            return 1;
        }
        struct pollfd query = {.fd = fd, .events = POLLIN};
        if (poll(&query, 1, 15000) <= 0) {
            android_res_cancel(fd);
            fputs("dig: lookup timed out\n", stderr);
            return 1;
        }
        int rcode = 0;
        len = android_res_nresult(fd, &rcode, reply, sizeof(reply));
        if (rcode) {
            fprintf(stderr, "dig: DNS status %d%s\n", rcode, rcode == ns_r_nxdomain ? " (NXDOMAIN)" : "");
            return 1;
        }
    } else {
        len = res_query(argv[1], ns_c_in, type, reply, sizeof(reply));
    }
    clock_gettime(CLOCK_MONOTONIC, &end);
    ns_msg msg;
    if (len <= 0 || (size_t)len > sizeof(reply) || ns_initparse(reply, len, &msg) < 0) {
        fputs("dig: no answer from Android's resolver\n", stderr);
        return 1;
    }
    for (int i = 0; i < ns_msg_count(msg, ns_s_an); ++i) {
        ns_rr record;
        char line[8192];
        if (ns_parserr(&msg, ns_s_an, i, &record) < 0 ||
            ns_sprintrr(&msg, &record, NULL, NULL, line, sizeof(line)) < 0) {
            fputs("dig: cannot display answer\n", stderr);
            return 1;
        }
        puts(line);
    }
    printf(";; Android resolver, %.1f ms\n", (end.tv_sec-start.tv_sec)*1000.0 + (end.tv_nsec-start.tv_nsec)/1e6);
    return 0;
}
