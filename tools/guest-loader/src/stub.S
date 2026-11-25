/* stub.S -- per-import observation trampoline (x86-64, Win64 ABI).
 *
 * gl_stub_template is copied into an RWX pool once per bound import and its
 * two 64-bit immediates are patched:
 *
 *   gl_stub_imm0  -> gl_stub_data* for this import
 *   gl_stub_imm1  -> gl_stub_dispatch
 *
 * The trampoline saves every argument register (RCX/RDX/R8/R9, XMM0-5) and
 * RAX (the varargs vector count), calls the dispatcher, restores the exact
 * call state and jumps to the target it returns.  A boundary or unbound stub
 * never returns: the dispatcher records the call and longjmps out.
 *
 * Stack discipline at entry: RSP % 16 == 8 (a call pushed the return address).
 * After `subq $0x108` RSP % 16 == 0, so the dispatcher's `call` sees the
 * required RSP % 16 == 8.  Bytes 0x00..0x1F are the callee shadow space;
 * 0x20..0xA8 hold the saved registers; the guest return address is at
 * 0x108 and its stack arguments start at 0x110.
 */
    .text
    .p2align 4
    .globl gl_stub_template
    .globl gl_stub_end
    .globl gl_stub_imm0
    .globl gl_stub_imm1
    .globl gl_stub_imm2

gl_stub_template:
    subq    $0x108, %rsp

    movq    %rcx, 0x20(%rsp)
    movq    %rdx, 0x28(%rsp)
    movq    %r8,  0x30(%rsp)
    movq    %r9,  0x38(%rsp)
    movq    %rax, 0x40(%rsp)

    movdqu  %xmm0, 0x50(%rsp)
    movdqu  %xmm1, 0x60(%rsp)
    movdqu  %xmm2, 0x70(%rsp)
    movdqu  %xmm3, 0x80(%rsp)
    movdqu  %xmm4, 0x90(%rsp)
    movdqu  %xmm5, 0xa0(%rsp)

    .byte   0x49, 0xBB              /* movabs $imm64, %r11 */
gl_stub_imm0:
    .quad   0x1122334455667788
    movq    %r11, 0xb0(%rsp)        /* keep the data pointer for the stop path */

    movq    %r11, %rcx              /* arg1: gl_stub_data* */
    leaq    0x20(%rsp), %rdx        /* arg2: saved registers */
    leaq    0x108(%rsp), %r8        /* arg3: return address, then stack args */

    .byte   0x48, 0xB8              /* movabs $imm64, %rax */
gl_stub_imm1:
    .quad   0x99AABBCCDDEEFF00

    callq   *%rax
    movq    %rax, %r10
    movq    0xb0(%rsp), %r11

    movdqu  0x50(%rsp), %xmm0
    movdqu  0x60(%rsp), %xmm1
    movdqu  0x70(%rsp), %xmm2
    movdqu  0x80(%rsp), %xmm3
    movdqu  0x90(%rsp), %xmm4
    movdqu  0xa0(%rsp), %xmm5

    movq    0x20(%rsp), %rcx
    movq    0x28(%rsp), %rdx
    movq    0x30(%rsp), %r8
    movq    0x38(%rsp), %r9
    movq    0x40(%rsp), %rax

    addq    $0x108, %rsp

    testq   %r10, %r10
    je      1f
    jmpq    *%r10
1:
    /* The dispatcher recorded the failure and returned NULL.  Jump to the
     * stop hook from the trampoline rather than longjmp-ing out of a called
     * frame, so the stack contains no synthetic code when it unwinds. */
    movq    %r11, %rcx
    .byte   0x48, 0xB8              /* movabs $imm64, %rax */
gl_stub_imm2:
    .quad   0x0102030405060708
    jmpq    *%rax
    int3

gl_stub_end:
