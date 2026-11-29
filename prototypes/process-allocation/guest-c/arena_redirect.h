/* Force-included (after <stdlib.h>) when compiling plugin code and the
 * generated bindings, so that their allocations go through the block arena. */
#ifndef PROTOTYPE_ARENA_REDIRECT_H
#define PROTOTYPE_ARENA_REDIRECT_H

#include "arena.h"

#define malloc arena_malloc
#define calloc arena_calloc
#define realloc arena_realloc
#define free arena_free

#endif
