#include <stdint.h>
// Keep session calls on the main thread. Console commands run on a worker. Copy the reply before the next call on that thread.
const char *yon_call(const char *request);
