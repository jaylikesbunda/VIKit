/* fx_forward_target -- the real body behind the forwarded export. */
__declspec(dllexport) int FxActual(int value)
{
    return value * 3 + 6;
}
