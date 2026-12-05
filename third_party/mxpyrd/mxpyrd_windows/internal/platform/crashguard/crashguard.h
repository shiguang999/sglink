#ifndef MXPYRD_CRASHGUARD_H
#define MXPYRD_CRASHGUARD_H
#include <wchar.h>
void mxpyrd_crashguard_install(const wchar_t *path);
void mxpyrd_crashguard_test_native(void);
#endif
