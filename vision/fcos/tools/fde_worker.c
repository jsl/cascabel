// fde_worker: Python-free native detector worker. One client, one request in flight, loopback-only (Unix socket).
// SPDX-License-Identifier: Apache-2.0 OR MIT
//
// Protocol v1 (little endian, fixed sizes; every field is validated, any violation closes the connection):
//   worker -> client on connect: hello { u32 magic 'FDW1', u32 version 1, u64 shm_bytes, char shm_name[64] }
//   client -> worker: request { u32 magic 'FDRQ', u32 seq, u32 w, u32 h, u32 stride, f32 thresh, u32 deadline_ms, u32 pad }
//       the frame is already in the shared-memory slot (bytes [0, stride*(h-1)+3w)).
//   worker -> client: reply { u32 magic 'FDRP', u32 seq, i32 n_or_err, u32 pad, f64 ms[5] } then n * 24 bytes
//       (f32 x1,y1,x2,y2,score, i32 label). A request whose processing exceeded deadline_ms still gets its reply,
//       with n_or_err = FDW_LATE (the client drops it: stale results are never used).
// The GPU work runs in this process only; the client never sees a device pointer or a CUDA error string beyond the code.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <time.h>
#include <unistd.h>

#include "fcos_engine.h"

#define FDW_LATE -100
#define MAGIC_HELLO 0x31574446u  // 'FDW1'
#define MAGIC_REQ 0x51524446u    // 'FDRQ'
#define MAGIC_REP 0x50524446u    // 'FDRP'

#pragma pack(push, 1)
typedef struct { uint32_t magic, version; uint64_t shm_bytes; char shm_name[64]; } hello_t;
typedef struct { uint32_t magic, seq, w, h, stride; float thresh; uint32_t deadline_ms, pad; } req_t;
typedef struct { uint32_t magic, seq; int32_t n; uint32_t pad; double ms[5]; } rep_t;
#pragma pack(pop)

static volatile sig_atomic_t stop = 0;
static void on_sig(int s) { (void)s; stop = 1; }

static int full_io(int fd, void* buf, size_t n, int wr) {
  char* p = buf;
  while (n) {
    ssize_t k = wr ? write(fd, p, n) : read(fd, p, n);
    if (k <= 0) { if (k < 0 && errno == EINTR && !stop) continue; return -1; }
    p += k; n -= (size_t)k;
  }
  return 0;
}
static uint8_t* slurp(const char* p, size_t* n) {
  FILE* f = fopen(p, "rb");
  if (!f) return NULL;
  fseek(f, 0, SEEK_END); *n = (size_t)ftell(f); rewind(f);
  uint8_t* b = malloc(*n + 1);
  if (!b || fread(b, 1, *n, f) != *n) { fclose(f); free(b); return NULL; }
  fclose(f); b[(*n)++] = 0;
  return b;
}
static double now_ms(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec * 1e3 + t.tv_nsec / 1e6; }

int main(int argc, char** argv) {
  if (argc != 6) { fprintf(stderr, "usage: fde_worker MODEL.onnx KERNELS.ptx SOCKET_PATH MAX_W MAX_H\n"); return 2; }
  int maxw = atoi(argv[4]), maxh = atoi(argv[5]);
  struct sigaction sa;
  memset(&sa, 0, sizeof sa);
  sa.sa_handler = on_sig;  // no SA_RESTART: a blocked accept()/read() must return EINTR so the worker drains
  sigaction(SIGTERM, &sa, NULL);
  sigaction(SIGINT, &sa, NULL);
  signal(SIGPIPE, SIG_IGN);
  size_t pn; uint8_t* ptx = slurp(argv[2], &pn);
  if (!ptx) { perror(argv[2]); return 2; }
  double t0 = now_ms();
  uint64_t eng;
  int rc = fde_open((const uint8_t*)argv[1], strlen(argv[1]) + 1, ptx, pn, maxw, maxh, 4096, &eng);
  if (rc) { uint8_t e[512]; size_t k = fde_last_error(e, sizeof e); fprintf(stderr, "fde_worker: open %d: %.*s\n", rc, (int)k, e); return 1; }
  // warm up (first-call cuDNN/ORT initialisation happens here, not on the first real frame)
  size_t warm_bytes = (size_t)maxw * 3 * maxh;
  uint8_t* warm = calloc(1, warm_bytes);
  float wo[500]; int32_t wl[100];
  fde_detect(eng, warm, warm_bytes, maxw, maxh, maxw * 3, 0.25f, wo, 500, wl, 100);
  free(warm);
  double t_ready = now_ms() - t0;

  char shm_name[64];
  snprintf(shm_name, sizeof shm_name, "/fdw-%d", (int)getpid());
  size_t shm_bytes = (size_t)maxw * 3 * maxh;
  int sfd = shm_open(shm_name, O_CREAT | O_EXCL | O_RDWR, 0600);
  if (sfd < 0 || ftruncate(sfd, (off_t)shm_bytes)) { perror("shm"); return 1; }
  uint8_t* shm = mmap(NULL, shm_bytes, PROT_READ | PROT_WRITE, MAP_SHARED, sfd, 0);
  if (shm == MAP_FAILED) { perror("mmap"); shm_unlink(shm_name); return 1; }

  int ls = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
  struct sockaddr_un a = { .sun_family = AF_UNIX };
  if (strlen(argv[3]) >= sizeof a.sun_path) { fprintf(stderr, "socket path too long\n"); return 2; }
  strcpy(a.sun_path, argv[3]);
  unlink(argv[3]);
  mode_t old = umask(0077);
  if (bind(ls, (struct sockaddr*)&a, sizeof a) || listen(ls, 1)) { perror("bind"); shm_unlink(shm_name); return 1; }
  umask(old);
  fprintf(stderr, "{\"fde_worker\":\"ready\",\"pid\":%d,\"ready_ms\":%.1f,\"shm\":\"%s\",\"socket\":\"%s\"}\n", (int)getpid(), t_ready, shm_name, argv[3]);
  uint64_t served = 0, late = 0, bad = 0;
  while (!stop) {
    int c = accept4(ls, NULL, NULL, SOCK_CLOEXEC);
    if (c < 0) { if (errno == EINTR) continue; break; }
    hello_t h = { MAGIC_HELLO, 1, shm_bytes, { 0 } };
    memcpy(h.shm_name, shm_name, strnlen(shm_name, sizeof h.shm_name - 1));
    if (full_io(c, &h, sizeof h, 1)) { close(c); continue; }
    req_t q;
    while (!stop && !full_io(c, &q, sizeof q, 0)) {
      double tr = now_ms();
      if (q.magic != MAGIC_REQ || q.w == 0 || q.h == 0 || q.stride < 3ull * q.w || q.w > (uint32_t)maxw ||
          q.h > (uint32_t)maxh || (uint64_t)q.stride * (q.h - 1) + 3ull * q.w > shm_bytes || q.deadline_ms == 0 ||
          q.deadline_ms > 60000) { bad++; break; }  // protocol violation: drop the connection
      static float out[500];
      static int32_t lab[100];
      size_t frame_len = (size_t)q.stride * (q.h - 1) + 3ull * q.w;
      int n = fde_detect(eng, shm, frame_len, (int32_t)q.w, (int32_t)q.h, (int32_t)q.stride, q.thresh, out, 500, lab, 100);
      rep_t r = { MAGIC_REP, q.seq, n, 0, { 0 } };
      fde_last_timing(eng, r.ms, 5);
      if (n >= 0 && now_ms() - tr > q.deadline_ms) { r.n = FDW_LATE; late++; }
      if (full_io(c, &r, sizeof r, 1)) break;
      if (r.n > 0) {
        uint8_t buf[100 * 24];
        for (int i = 0; i < r.n; i++) { memcpy(buf + i * 24, &out[i * 5], 20); memcpy(buf + i * 24 + 20, &lab[i], 4); }
        if (full_io(c, buf, (size_t)r.n * 24, 1)) break;
      }
      served++;
    }
    close(c);
  }
  fprintf(stderr, "{\"fde_worker\":\"drained\",\"served\":%llu,\"late\":%llu,\"protocol_errors\":%llu}\n",
          (unsigned long long)served, (unsigned long long)late, (unsigned long long)bad);
  close(ls); unlink(argv[3]);
  munmap(shm, shm_bytes); shm_unlink(shm_name);
  fde_close(eng);
  return 0;
}
