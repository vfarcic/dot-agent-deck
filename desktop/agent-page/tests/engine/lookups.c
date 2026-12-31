/* Preloaded into the web engine's processes: writes down each name looked up. */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <fcntl.h>
#include <netdb.h>
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>

int getaddrinfo(const char *name, const char *service, const struct addrinfo *hints,
                struct addrinfo **result) {
    static int (*real)(const char *, const char *, const struct addrinfo *, struct addrinfo **);
    if (!real) real = dlsym(RTLD_NEXT, "getaddrinfo");
    const char *log = getenv("DAD_PAGE_ENGINE_LOOKUPS");
    if (name && log) {
        char line[512];
        /* `snprintf` returns the length it wanted, not the one that fitted. */
        size_t length = snprintf(line, sizeof line, "%s\n", name);
        if (length >= sizeof line) length = sizeof line - 1;
        int file = open(log, O_WRONLY | O_APPEND);
        if (file >= 0) {
            if (write(file, line, length) < 0) {}
            close(file);
        }
    }
    return real(name, service, hints, result);
}
