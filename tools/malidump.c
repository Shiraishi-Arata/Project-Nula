/*
 * malidump.c - LD_PRELOAD helper that dumps a process's small mali mappings.
 *
 * The CS ring, the queue init stream and descriptor BOs are ordinary
 * /dev/mali0 mappings of the owning process; dumping them from inside avoids
 * the ptrace restriction that blocks /proc/<pid>/mem from outside.
 */
#define _GNU_SOURCE
#include <fcntl.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#define MAX_DUMP_SIZE (64 * 1024)

static void *
dump_thread(void *arg)
{
   unsigned delay = (unsigned)(uintptr_t)arg;
   sleep(delay);

   FILE *maps = fopen("/proc/self/maps", "r");
   if (!maps)
      return NULL;

   const char *force_env = getenv("MALIDUMP_FORCE_ADDR");
   unsigned long force_addr = force_env ? strtoul(force_env, NULL, 0) : 0;
   const char *force_size_env = getenv("MALIDUMP_FORCE_SIZE");
   unsigned long force_size = force_size_env ? strtoul(force_size_env, NULL, 0)
                                             : MAX_DUMP_SIZE;

   const char *skip_zero_env = getenv("MALIDUMP_FORCE_NONZERO");
   int skip_zero = skip_zero_env ? atoi(skip_zero_env) : 0;
   const char *repeat_env = getenv("MALIDUMP_REPEAT");
   unsigned repeat = repeat_env ? (unsigned)atoi(repeat_env) : 1;
   const char *interval_env = getenv("MALIDUMP_INTERVAL");
   unsigned interval_ms = interval_env ? (unsigned)atoi(interval_env) : 100;
   if (repeat < 1)
      repeat = 1;

   char line[512];
   unsigned dumped = 0;
   for (unsigned iter = 0; iter < repeat; iter++) {
      if (iter) {
         usleep(interval_ms * 1000);
         rewind(maps);
      }
   while (fgets(line, sizeof(line), maps)) {
      if (!strstr(line, "/dev/mali0"))
         continue;

      unsigned long start, end, offset;
      char perms[8];
      if (sscanf(line, "%lx-%lx %7s %lx", &start, &end, perms, &offset) != 4)
         continue;
      /* A forced address is dumped even from a mapping larger than the
       * normal cap, so the FAU constant block can be captured. */
      if (force_addr && start <= force_addr && force_addr < end) {
         unsigned long from = force_addr;
         unsigned long len = force_size;
         if (from + len > end)
            len = end - from;
         /* High-frequency sampling of a live ring: most captures are all
          * zero, so only keep the ones that contain something. */
         if (skip_zero) {
            const unsigned char *p = (const unsigned char *)from;
            unsigned long i;
            for (i = 0; i < len && p[i] == 0; i++)
               ;
            if (i == len)
               continue;
         }
         char path[160];
         snprintf(path, sizeof(path), "/tmp/malidump_forced_%lx_%lx_%u.bin",
                  from, len, iter);
         int out = open(path, O_CREAT | O_TRUNC | O_WRONLY, 0644);
         if (out >= 0) {
            ssize_t n = write(out, (const void *)from, len);
            close(out);
            if (n > 0)
               dumped++;
         }
         continue;
      }
      if (iter || perms[0] != 'r' || end - start > MAX_DUMP_SIZE)
         continue;

      char path[160];
      snprintf(path, sizeof(path), "/tmp/malidump_%d_%lx_%lx.bin", getpid(),
               offset, start);
      int out = open(path, O_CREAT | O_TRUNC | O_WRONLY, 0644);
      if (out < 0)
         continue;
      ssize_t n = write(out, (const void *)start, end - start);
      close(out);
      if (n > 0)
         dumped++;
   }
   }
   fclose(maps);
   fprintf(stderr, "malidump: %u mappings\\n", dumped);
   return NULL;
}

__attribute__((constructor)) static void
malidump_init(void)
{
   const char *delay = getenv("MALIDUMP_DELAY");
   pthread_t t;
   if (pthread_create(&t, NULL, dump_thread,
                      (void *)(uintptr_t)(delay ? atoi(delay) : 6)) == 0)
      pthread_detach(t);
}
