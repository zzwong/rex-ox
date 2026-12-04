#define _POSIX_C_SOURCE 200809L
#include <errno.h>
#include <fcntl.h>
#include <netdb.h>
#include <stdlib.h>
#include <unistd.h>

// Count real calls at the libc boundary without reaching DNS or the network.
static void mark(char kind) {
    int fd = open(getenv("REX_TEST_NETWORK_CALLS"), O_WRONLY | O_APPEND);
    if (fd < 0 || write(fd, &kind, 1) != 1 || close(fd) < 0)
        _exit(125);
}

int getaddrinfo(const char *node, const char *service, const struct addrinfo *hints,
                struct addrinfo **result) {
    mark('R');
    return EAI_NONAME;
}

int connect(int fd, const struct sockaddr *address, socklen_t len) {
    mark('C');
    errno = ECONNREFUSED;
    return -1;
}
