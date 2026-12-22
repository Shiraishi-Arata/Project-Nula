/*
 * shaderdump.c - LD_PRELOAD helper that dumps GPU-executable mappings.
 *
 * The EXEC_VA BOs are PFNMAP mappings, so /proc/<pid>/mem cannot read them
 * from outside the process.  From inside, the CPU mapping is ordinary
 * readable memory, so a thread in the target process can copy it out.
 */
#define _GNU_SOURCE
#include <fcntl.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static void *
dump_thread(void *arg)
{
   unsigned delay = (unsigned)(uintptr_t)arg;
   sleep(delay);

   FILE *maps = fopen("/proc/self/maps", "r");
   if (!maps)
      return NULL;

   char line[512];
   unsigned dumped = 0;
   while (fgets(line, sizeof(line), maps)) {
      if (!strstr(line, "/dev/mali0"))
         continue;

      unsigned long start, end, offset;
      char perms[8];
      if (sscanf(line, "%lx-%lx %7s %lx", &start, &end, &perms, &offset) != 4)
         continue;
      if (offset < 0x8000000000UL || perms[0] != 'r')
         continue;

      char path[128];
      snprintf(path, sizeof(path), "/tmp/shader_%d_%lx.bin", getpid(), offset);
      int out = open(path, O_CREAT | O_TRUNC | O_WRONLY, 0644);
      if (out < 0)
         continue;
      ssize_t n = write(out, (const void *)start, end - start);
      close(out);
      if (n > 0) {
         dumped++;
         fprintf(stderr, "shaderdump: %s (%ld bytes) from 0x%lx\n", path,
                 (long)n, start);
      }
   }
   fclose(maps);
   fprintf(stderr, "shaderdump: %u executable regions\n", dumped);
   return NULL;
}

__attribute__((constructor)) static void
shaderdump_init(void)
{
   const char *delay = getenv("SHADERDUMP_DELAY");
   pthread_t t;
   if (pthread_create(&t, NULL, dump_thread,
                      (void *)(uintptr_t)(delay ? atoi(delay) : 8)) == 0)
      pthread_detach(t);
}
