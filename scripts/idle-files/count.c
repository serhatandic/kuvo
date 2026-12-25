// Loaded into a kuvo-box a measurement started (DYLD_INSERT_LIBRARIES): notes each file it opens,
// looks at or flushes, and the calls that led there. scripts/measure-idle-files.mjs reads it.
#include <dirent.h>
#include <execinfo.h>
#include <fcntl.h>
#include <mach-o/dyld.h>
#include <mach-o/loader.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/param.h>
#include <sys/stat.h>
#include <unistd.h>

static int out = -1;
static __thread int inside;

__attribute__((constructor)) static void begin(void) {
  const char *folder = getenv("KUVO_COUNT_FILES");
  if (!folder || strcmp(getprogname(), "kuvo-box")) return;
  char name[MAXPATHLEN];
  snprintf(name, sizeof name, "%s/%d", folder, getpid());
  out = open(name, O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC, 0600);
  for (unsigned n = 0; n < _dyld_image_count(); n++) {
    const struct mach_header *image = _dyld_get_image_header(n);
    if (image->filetype == MH_EXECUTE) dprintf(out, "base\t%p\n", (void *)image);
  }
}

static void note(const char *what, const char *path) {
  if (out < 0 || inside || !path) return;
  inside = 1;
  void *calls[64];
  int count = backtrace(calls, 64);
  char line[4096];
  int at = snprintf(line, 2600, "%s\t%s\t", what, path);
  if (at > 2599) at = 2599;
  for (int n = 2; n < count && at < 4000; n++) at += snprintf(line + at, 24, "%p ", calls[n]);
  line[at++] = '\n';
  write(out, line, at);
  inside = 0;
}
static void note_file(const char *what, int file) {
  char path[MAXPATHLEN];
  if (out < 0 || inside) return;
  inside = 1;
  int found = fcntl(file, F_GETPATH, path);
  inside = 0;
  if (found == 0) note(what, path);
}

static int my_open(const char *path, int flags, ...) {
  va_list more; va_start(more, flags); int mode = va_arg(more, int); va_end(more);
  note("open", path);
  return open(path, flags, mode);
}
static int my_openat(int folder, const char *path, int flags, ...) {
  va_list more; va_start(more, flags); int mode = va_arg(more, int); va_end(more);
  note("open", path);
  return openat(folder, path, flags, mode);
}
static int my_stat(const char *path, struct stat *into) { note("look", path); return stat(path, into); }
static int my_lstat(const char *path, struct stat *into) { note("look", path); return lstat(path, into); }
static DIR *my_opendir(const char *path) { note("list", path); return opendir(path); }
static int my_fsync(int file) { note_file("flush", file); return fsync(file); }
static int my_fcntl(int file, int what, ...) {
  va_list more; va_start(more, what); void *with = va_arg(more, void *); va_end(more);
  if (what == F_FULLFSYNC) note_file("settle", file);
  else if (what == F_BARRIERFSYNC) note_file("flush", file);
  return fcntl(file, what, with);
}

#define SWAP(mine, theirs) \
  __attribute__((used, section("__DATA,__interpose"))) static struct { const void *a, *b; } swap_##theirs = {mine, theirs};
SWAP(my_open, open)
SWAP(my_openat, openat)
SWAP(my_stat, stat)
SWAP(my_lstat, lstat)
SWAP(my_opendir, opendir)
SWAP(my_fsync, fsync)
SWAP(my_fcntl, fcntl)
