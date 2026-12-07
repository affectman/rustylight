/*
 * getauxval() for the glibc 2.12 sysroot of the webOS SDK.
 *
 * Rust's std and ring call getauxval(), which glibc only has since 2.16. The SDK links
 * against glibc 2.12 so the binary runs on every webOS release; the TVs we target ship a
 * newer glibc, but the linker only sees the old one. This definition lives in the
 * executable and answers from /proc/self/auxv, which every kernel the TVs run provides
 * (and which qemu-arm emulates for the armv7 tests).
 */
#include <elf.h>
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <unistd.h>

static Elf32_auxv_t entries[64];
static int count;
static pthread_once_t loaded = PTHREAD_ONCE_INIT;

static void load(void)
{
    int fd = open("/proc/self/auxv", O_RDONLY | O_CLOEXEC);
    if (fd < 0)
        return;
    ssize_t read_bytes = read(fd, entries, sizeof entries);
    close(fd);
    if (read_bytes > 0)
        count = (int)(read_bytes / (ssize_t)sizeof entries[0]);
}

unsigned long getauxval(unsigned long type)
{
    pthread_once(&loaded, load);
    for (int i = 0; i < count && entries[i].a_type != AT_NULL; i++) {
        if (entries[i].a_type == type)
            return entries[i].a_un.a_val;
    }
    errno = ENOENT;
    return 0;
}
