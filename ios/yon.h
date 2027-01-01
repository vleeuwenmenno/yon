#include <stdint.h>
uint64_t yon_reset_speed(void);
// Keep session calls on the main thread. Independent probes and speed tests use workers. Copy the reply before the next call on that thread.
const char *yon_call(const char *request);
