// SPDX-License-Identifier: GPL-3.0-or-later
// Reconstructed interoperability shader source. Contains no game bytecode.

#ifndef LARP_VIEW_HEAP_LAYOUT_INCLUDED
#define LARP_VIEW_HEAP_LAYOUT_INCLUDED

#ifndef LARP_VIEW_HEAP_SIZE
#define LARP_VIEW_HEAP_SIZE 1000000u
#endif
static const uint NULL_SLOT = LARP_VIEW_HEAP_SIZE - 1u;
static const uint TITLE_LIMIT = NULL_SLOT - 1u - (1u << 17u) - (1u << 18u);
static const uint HEAP_VIEW_SLOT = TITLE_LIMIT + 1u;

#endif
