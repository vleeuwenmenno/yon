#include <stdint.h>
// Keep session calls on the main thread. Console and key protection calls may run on workers. Copy the reply before the next call on that thread.
const char *yon_call(const char *request);
