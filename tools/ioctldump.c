/*
 * ioctldump.c - LD_PRELOAD helper that logs every ioctl request and its
 * argument bytes, so two driver runs can be diffed at the payload level.
 *
 * With IOCTLDUMP_KICK_DIR set, every CS_QUEUE_KICK also copies the command
 * stream ring (512 KiB) to <dir>/kick_<pid>_<seq>.bin right before the kick
 * returns - the only moment the submitted entries are still live in the
 * ring, since the firmware clears them as it consumes them.
 */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <fcntl.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <unistd.h>

#define KICK_RING_SIZE (512 * 1024)
#define KICK_MAX_DUMPS 24

static int (*real_ioctl)(int, unsigned long, ...);
static FILE *log_fp;
static const char *kick_dir;
static unsigned kick_seq;

static int
is_zero(const unsigned char *p, size_t n)
{
   size_t i;
   for (i = 0; i < n && p[i] == 0; i++)
      ;
   return i == n;
}

__attribute__((constructor)) static void
ioctldump_init(void)
{
   real_ioctl = dlsym(RTLD_NEXT, "ioctl");
   const char *path = getenv("IOCTLDUMP_LOG");
   if (!path)
      path = "/tmp/ioctldump.log";
   log_fp = fopen(path, "a");
   kick_dir = getenv("IOCTLDUMP_KICK_DIR");
}

int
ioctl(int fd, unsigned long req, ...)
{
   va_list ap;
   va_start(ap, req);
   void *arg = va_arg(ap, void *);
   va_end(ap);

   if (!real_ioctl)
      real_ioctl = dlsym(RTLD_NEXT, "ioctl");
   int ret = real_ioctl(fd, req, arg);

   if (log_fp && _IOC_TYPE(req) == 0x80) {
      unsigned size = _IOC_SIZE(req), i;
      const unsigned char *b = arg;
      fprintf(log_fp, "req=0x%lx nr=0x%x size=%u ret=%d", req,
              _IOC_NR(req), size, ret);
      for (i = 0; b && i < size && i < 128; i++)
         fprintf(log_fp, " %02x", b[i]);
      fputc('\n', log_fp);
      fflush(log_fp);
   }

   /* CS_QUEUE_KICK: { uint64_t buffer_gpu_addr; } - SAME_VA, so the ring is
    * readable here.  Capture it before the firmware consumes the entries. */
   if (kick_dir && ret == 0 && _IOC_TYPE(req) == 0x80 && _IOC_NR(req) == 37 &&
       arg && kick_seq < KICK_MAX_DUMPS) {
      const uint64_t ring_addr = *(const uint64_t *)arg;
      const unsigned char *ring = (const unsigned char *)ring_addr;
      if (ring && !is_zero(ring, KICK_RING_SIZE)) {
         char path[256];
         snprintf(path, sizeof(path), "%s/kick_%d_%u.bin", kick_dir,
                  (int)getpid(), kick_seq);
         int out = open(path, O_CREAT | O_TRUNC | O_WRONLY, 0644);
         if (out >= 0) {
            ssize_t n = write(out, ring, KICK_RING_SIZE);
            close(out);
            if (n > 0)
               kick_seq++;
         }
      }
   }
   return ret;
}
