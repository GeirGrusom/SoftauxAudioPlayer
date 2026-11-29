/* The block arena for C plugins. See arena.c. */
#ifndef PROTOTYPE_ARENA_H
#define PROTOTYPE_ARENA_H

#include <stddef.h>
#include <stdint.h>

/* Reserves the arena. Called once, from prepare. */
void arena_reserve(size_t bytes);

/* Allocation requests since instantiation: total, served by the arena, served
 * by the general allocator; and the most bytes the arena has held at once. */
void arena_counters(uint64_t counters[4]);

/* Replacements for the C library functions of the same names. */
void *arena_malloc(size_t size);
void *arena_calloc(size_t count, size_t size);
void *arena_realloc(void *pointer, size_t size);
void arena_free(void *pointer);

#endif
