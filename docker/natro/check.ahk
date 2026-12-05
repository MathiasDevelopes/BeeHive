#Requires AutoHotkey v2.0
#SingleInstance Off
; natro-test check: does Natro see the game? Looks only, sends no input.
; Usage: AutoHotkey32.exe check.ahk <natro folder> <out folder>
; Writes <out>\report.txt and <out>\natro-sees.png (the whole screen, as Natro reads it).
natro := A_Args[1], out := A_Args[2]
#Include %A_ScriptDir%\..\app\lib\Gdip_All.ahk
#Include %A_ScriptDir%\..\app\lib\Gdip_ImageSearch.ahk
#Include %A_ScriptDir%\..\app\lib\Roblox.ahk
CoordMode "Pixel", "Screen"
report := out "\report.txt"
try FileDelete report
log(s) => FileAppend(s "`n", report)

pToken := Gdip_Startup()
bitmaps := Map(), bitmaps.CaseSense := 0
#Include %A_ScriptDir%\..\app\nm_image_assets\offset\bitmaps.ahk

log("screen " A_ScreenWidth "x" A_ScreenHeight)

; the window Natro plays in: our stand-in, started the way the game would be
if !WinExist("Roblox ahk_exe RobloxPlayerBeta.exe") {
    Run '"C:\beehive\RobloxPlayerBeta.exe"'
    WinWait "Roblox ahk_exe RobloxPlayerBeta.exe", , 10
}
if !GetRobloxClientPos() {
    log("FAIL no Roblox window")
    ExitApp 1
}
log("window " windowX "," windowY " " windowWidth "x" windowHeight)

; 1. what Natro sees, and how fast
t := A_TickCount
pBM := Gdip_BitmapFromScreen("0|0|" A_ScreenWidth "|" A_ScreenHeight)
ms := A_TickCount - t
Gdip_SaveBitmapToFile(pBM, out "\natro-sees.png")
blank := 1
Loop 16 {
    if (Gdip_GetPixel(pBM, Mod(A_Index * 397, A_ScreenWidth), Mod(A_Index * 211, A_ScreenHeight)) & 0xFFFFFF)
        blank := 0
}
Gdip_DisposeImage(pBM)
log("screenshot " (blank ? "FAIL all black (is the game running on this account?)" : "ok") " (" ms " ms for the whole screen)")

; 2. the first thing Natro's Start looks for: the pollen bar at the top, which fixes its offset
offset := GetYOffset(, &fail)
log("GUI offset " (fail ? "FAIL not found: Natro would stop with 'Unable to detect in-game GUI offset'" : "ok, " offset))

; 3. a few single pixels, to time the cheap path
t := A_TickCount
Loop 100
    PixelGetColor(windowX + windowWidth // 2, windowY + 5)
log("100 single pixels: " (A_TickCount - t) " ms")

Gdip_Shutdown(pToken)
ExitApp fail || blank
