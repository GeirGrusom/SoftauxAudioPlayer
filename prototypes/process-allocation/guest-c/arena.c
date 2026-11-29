/* The block arena: serves allocation requests by bumping a pointer inside a
 * region reserved at prepare.
 *
 * The Component Model places list arguments in guest memory by calling the
 * guest's cabi_realloc, so every process call asks for memory. Once the arena
 * is reserved those requests are served from it: nothing is searched, split or
 * grown. When the last arena allocation of a call has been released (which the
 * generated post-return function does for the returned block) the arena is
 * empty again and the pointer returns to the start.
 *
 * A request that does not fit the arena falls back to the C library's
 * allocator and is counted, so the host can see that it happened.
 *
 * Plugin code and the generated bindings are compiled with arena_redirect.h
 * force-included, which maps malloc, calloc, realloc and free onto the
 * arena_* functions below. The plugin author's own allocations and the frees
 * in the generated bindings therefore go through here too. This file is
 * compiled without the redirect and calls the C library directly.
 */
#include "arena.h"

#include <stdbool.h>
#include <stdlib.h>
#include <string.h>

/* What malloc guarantees on wasm32. */
#define MALLOC_ALIGN 16

static uint8_t *base;
static size_t capacity;
static size_t used; /* bytes handed out since the arena was last empty */
static size_t live; /* arena allocations not yet released */

static uint64_t total_requests;
static uint64_t arena_requests;
static uint64_t general_requests;
static uint64_t high_water;

void arena_reserve(size_t bytes) {
  if (base != NULL) return;
  uint8_t *region = malloc(bytes);
  if (region == NULL) __builtin_trap();
  capacity = bytes;
  base = region;
}

void arena_counters(uint64_t counters[4]) {
  counters[0] = total_requests;
  counters[1] = arena_requests;
  counters[2] = general_requests;
  counters[3] = high_water;
}

static bool in_arena(const void *pointer) {
  const uint8_t *address = pointer;
  return base != NULL && address >= base && address < base + capacity;
}

/* Returns NULL when the arena is not reserved or the request does not fit. */
static void *arena_take(size_t align, size_t size) {
  if (base == NULL) return NULL;
  size_t start = (used + align - 1) & ~(align - 1);
  if (start > capacity || size > capacity - start) return NULL;
  used = start + size;
  live += 1;
  arena_requests += 1;
  if (used > high_water) high_water = used;
  return base + start;
}

static void arena_release(void) {
  live -= 1;
  if (live == 0) used = 0;
}

static void *allocate(size_t align, size_t size) {
  total_requests += 1;
  void *block = arena_take(align, size);
  if (block != NULL) return block;
  general_requests += 1;
  return malloc(size);
}

static void *reallocate(void *pointer, size_t old_size, size_t align, size_t new_size) {
  if (pointer == NULL) return allocate(align, new_size);
  if (!in_arena(pointer)) {
    total_requests += 1;
    general_requests += 1;
    return realloc(pointer, new_size);
  }
  void *block = allocate(align, new_size);
  if (block != NULL) memcpy(block, pointer, old_size < new_size ? old_size : new_size);
  arena_release();
  return block;
}

/* Replaces the weak definition in the generated bindings. */
__attribute__((__export_name__("cabi_realloc")))
void *cabi_realloc(void *pointer, size_t old_size, size_t align, size_t new_size) {
  if (new_size == 0) return (void *)align;
  void *block = reallocate(pointer, old_size, align, new_size);
  if (block == NULL) __builtin_trap();
  return block;
}

void *arena_malloc(size_t size) { return allocate(MALLOC_ALIGN, size); }

void *arena_calloc(size_t count, size_t size) {
  size_t bytes;
  if (__builtin_mul_overflow(count, size, &bytes)) return NULL;
  void *block = allocate(MALLOC_ALIGN, bytes);
  if (block != NULL) memset(block, 0, bytes);
  return block;
}

void *arena_realloc(void *pointer, size_t size) {
  /* The old size of an arena block is not recorded, so an arena block cannot
   * be resized through realloc. Nothing in the prototype does so. */
  if (in_arena(pointer)) __builtin_trap();
  return reallocate(pointer, 0, MALLOC_ALIGN, size);
}

void arena_free(void *pointer) {
  if (in_arena(pointer)) {
    arena_release();
    return;
  }
  free(pointer);
}
