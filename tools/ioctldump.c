/*
 * ioctldump.c - LD_PRELOAD helper that logs every ioctl request and its
 * argument bytes, so two driver runs can be diffed at the payload level.
 */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/ioctl.h>
#include <unistd.h>

static int (*real_ioctl)(int, unsigned long, ...);
static FILE *log_fp;

__attribute__((constructor)) static void
ioctldump_init(void)
{
   real_ioctl = dlsym(RTLD_NEXT, "ioctl");
   const char *path = getenv("IOCTLDUMP_LOG");
   if (!path)
      path = "/tmp/ioctldump.log";
   log_fp = fopen(path, "a");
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
   return ret;
}
