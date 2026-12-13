// The entries of `by_hash::BOUNDED_SCALAR_READS`: data only, read by the code
// there; not part of the translator's identity (`crate::sources`): each
// program's cache key takes what applies to it (`crate::emit::rules_for`).
&[
    // Decoration blur horizontal and vertical passes: computed scalar SRV reads
    // past the 16-byte view must return zero (bounded raw view) rather than
    // reading adjacent constants in the heap.
    0xfd67_a8f1_ed9d_bd52,
    0x99c7_7b68_6a2d_332c,
]
