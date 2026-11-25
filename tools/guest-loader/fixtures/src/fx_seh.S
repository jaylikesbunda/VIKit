/* fx_seh.S -- a hand-written table-based SEH frame.
 *
 * MinGW GCC has no __try/__except syntax, so this function carries its own
 * RUNTIME_FUNCTION and UNWIND_INFO pointing at __C_specific_handler with one
 * scope record.  The scope's filter is seh_handler (C); its jump target is the
 * instruction after the fault.  If the loader does not register .pdata, the
 * access violation is fatal and the fixture fails.
 */
    .text
    .globl seh_probe
    .globl seh_resume
    .globl seh_probe_end
    .p2align 4
seh_probe:
    movq $0, %rax
    movl (%rax), %eax
seh_resume:
    movl $1, %eax
    ret
seh_probe_end:

    .section .pdata,"dr"
    .p2align 2
    .long seh_probe@IMGREL
    .long seh_probe_end@IMGREL
    .long seh_unwind@IMGREL

    .section .xdata,"dr"
    .p2align 2
seh_unwind:
    .byte 0x09                  /* version 1, UNW_FLAG_EHANDLER */
    .byte 0                     /* SizeOfProlog */
    .byte 0                     /* CountOfCodes */
    .byte 0                     /* FrameRegister / FrameOffset */
    .long __C_specific_handler@IMGREL
    .long 1                     /* scope record count */
    .long seh_probe@IMGREL      /* BeginAddress */
    .long seh_resume@IMGREL     /* EndAddress */
    .long seh_handler@IMGREL    /* filter */
    .long seh_resume@IMGREL     /* continuation after EXCEPTION_EXECUTE_HANDLER */
