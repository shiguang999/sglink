// SPDX-License-Identifier: AGPL-3.0-or-later
// SgLink: system-clipboard glue for the PC <-> phone interconnect link.
// Lives in the GUI layer because SDL is only linked there.

#include <SDL3/SDL_clipboard.h>

#include <cstdlib>

#include "sglink/link.h"

namespace crossdesk::sglink {

bool ApplySystemClipboardText(const std::string& text) {
  return SDL_SetClipboardText(text.c_str());
}

bool ReadSystemClipboardText(std::string& text) {
  char* value = SDL_GetClipboardText();
  if (value == nullptr) return false;
  text.assign(value);
  SDL_free(value);
  return true;
}

}  // namespace crossdesk::sglink
