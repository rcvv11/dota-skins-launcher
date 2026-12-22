#pragma once

namespace dsl {

extern "C" {
extern void* g_dslOrigMsg;
extern void* g_dslOrigLog;
extern void* g_dslOrigLogDirect;

bool DslTryInterceptFmt(const char* fmt, const void* arg1);
bool DslTryInterceptDirect(const char* msg);

void DslHookedMsg();
void DslHookedLog();
void DslHookedLogDirect();
}

}  // namespace dsl
