#pragma once

#include "types.h"

namespace dsl {

// --- Shared Panorama UI state ---
using RunScriptFn = void (*)(void* engine, void* panel, const char* script, const char* path, uint64_t lineCol);
extern RunScriptFn g_OrigRunScript;
extern thread_local bool t_inOurScript;
extern void* g_uiEngine;
extern thread_local void* g_injectPanel;
extern std::atomic<void*> g_loopPanels[2];
extern const char* const kLoopNames[2];
extern std::atomic<LONG> g_glowsSent[2];

// --- panorama.cpp ---
void RunDynamicScript(void* panel, const char* tag, const std::string& script);
void SendDressedState(int kind, void* panel, const std::string& dressedObj, bool force = false);
void ResetDressedSentState(int kind);
void MaybeSendGlows(int kind);
void MaybeRefreshPreview();
DWORD WINAPI HookPanorama(LPVOID);

}  // namespace dsl
