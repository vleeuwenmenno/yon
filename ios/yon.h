// Keep session calls on the main thread. Independent probes and speed tests use workers. Copy the reply before the next call on that thread.
const char *yon_call(const char *request);
