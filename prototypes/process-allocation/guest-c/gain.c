/* Prototype DSP plugin in C: a gain, using the block arena in arena.c.
 * The counterpart of ../guest-rust. See ../README.md. */
#include <stdlib.h>
#include <string.h>

#include "arena.h"
#include "generated/dsp_plugin.h"

/* Parameter changes per block the arena is sized for. */
#define MAX_CHANGES_PER_BLOCK 64
/* Headroom for alignment padding and small scratch allocations. */
#define ARENA_MARGIN 1024

static float gain;

bool exports_softaux_plugin_dsp_prepare(
    exports_softaux_plugin_dsp_stream_config_t *config,
    exports_softaux_plugin_dsp_list_param_value_t *params,
    exports_softaux_plugin_dsp_stream_info_t *ret,
    exports_softaux_plugin_dsp_plugin_error_t *err) {
  bool valid = params->len >= 1 &&
               params->ptr[0].tag == SOFTAUX_PLUGIN_TYPES_PARAM_VALUE_NUMBER;
  if (valid) gain = params->ptr[0].val.number;
  exports_softaux_plugin_dsp_list_param_value_free(params);
  if (!valid) {
    err->tag = SOFTAUX_PLUGIN_TYPES_PLUGIN_ERROR_FAILED;
    dsp_plugin_string_dup(&err->val.failed, "parameter 0 must be a number");
    return false;
  }

  size_t block_bytes =
      (size_t)config->max_block_frames * config->channels * sizeof(float);
  arena_reserve(block_bytes +
                MAX_CHANGES_PER_BLOCK * sizeof(exports_softaux_plugin_dsp_param_change_t) +
                ARENA_MARGIN);

  ret->latency_frames = 0;
  ret->tail_frames = 0;
  return true;
}

void exports_softaux_plugin_dsp_process(
    dsp_plugin_list_f32_t *samples,
    exports_softaux_plugin_dsp_list_param_change_t *changes,
    dsp_plugin_list_f32_t *ret) {
  /* A change applies from the start of the block; sample-accurate offsets are
   * not what this prototype measures. */
  for (size_t i = 0; i < changes->len; i++) {
    const exports_softaux_plugin_dsp_param_change_t *change = &changes->ptr[i];
    if (change->param == 0 &&
        change->value.tag == SOFTAUX_PLUGIN_TYPES_PARAM_VALUE_NUMBER) {
      gain = change->value.val.number;
    }
  }
  exports_softaux_plugin_dsp_list_param_change_free(changes);

  for (size_t i = 0; i < samples->len; i++) samples->ptr[i] *= gain;

  /* The block the host wrote into the arena is returned in place. */
  *ret = *samples;
}

void exports_softaux_plugin_dsp_reset(void) {}

/* Prototype only: reports the allocator's counters instead of plugin state. */
void exports_softaux_plugin_dsp_save_state(dsp_plugin_list_u8_t *ret) {
  uint64_t counters[4];
  arena_counters(counters);
  ret->len = sizeof counters;
  ret->ptr = malloc(sizeof counters);
  if (ret->ptr == NULL) abort();
  memcpy(ret->ptr, counters, sizeof counters);
}

bool exports_softaux_plugin_dsp_load_state(
    dsp_plugin_list_u8_t *state,
    exports_softaux_plugin_dsp_plugin_error_t *err) {
  (void)err;
  dsp_plugin_list_u8_free(state);
  return true;
}
