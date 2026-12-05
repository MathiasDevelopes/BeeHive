#Requires AutoHotkey v2.0
#SingleInstance Off
; Checks what Natro relies on, under headless Wine with the BeeHive patches.
; Usage: AutoHotkey32.exe test.ahk <fakes dir> <out file>   (Natro's lib\ copied to natro-lib\ next to this file)
fakes := A_Args[1], out := A_Args[2]
#Include *i %A_ScriptDir%\natro-lib\Gdip_All.ahk
#Include *i %A_ScriptDir%\natro-lib\Gdip_ImageSearch.ahk
CoordMode "Mouse", "Screen"
CoordMode "Pixel", "Screen"
SendMode "Event"
log(s) => FileAppend(s "`n", out)
expect(x, y) => Format("0x{:02X}{:02X}{:02X}", (x // 256) * 16 + (y // 256), Mod(y, 256), Mod(x, 256))

log("screen " A_ScreenWidth "x" A_ScreenHeight)
; 1. built-in PixelGetColor (GetDC(0) + GetPixel)
for pt in [[10, 20], [1000, 500], [1919, 1079]]
    log("PixelGetColor " pt[1] "," pt[2] " = " PixelGetColor(pt[1], pt[2]) " want " expect(pt[1], pt[2]))
; 2. built-in PixelSearch (BitBlt) for a color that only exists at (300,7)
c := expect(300, 7)
try r := PixelSearch(&px, &py, 200, 0, 400, 20, c, 0), log("PixelSearch " r " at " (r ? px "," py : "-") " want 300,7")
catch as e
    log("PixelSearch error " e.Message)
; 3. built-in ImageSearch
try r := ImageSearch(&ix, &iy, 1000, 500, 1900, 1000, "*10 " fakes "\magenta.bmp"), log("ImageSearch " r " at " (r ? ix "," iy : "-") " want 1500,700")
catch as e
    log("ImageSearch error " e.Message)
; 4. Natro's way: Gdip_BitmapFromScreen + Gdip_GetPixel + Gdip_ImageSearch
pToken := Gdip_Startup()
pBM := Gdip_BitmapFromScreen("1000|500|900|500")
log("Gdip size " Gdip_GetImageWidth(pBM) "x" Gdip_GetImageHeight(pBM) " pixel(0,0) " Format("0x{:06X}", Gdip_GetPixel(pBM, 0, 0) & 0xFFFFFF) " want " expect(1000, 500))
pNeedle := Gdip_CreateBitmapFromFile(fakes "\magenta.bmp")
n := Gdip_ImageSearch(pBM, pNeedle, &list, , , , , 10)
log("Gdip_ImageSearch " n " at " list " want 500,200")
Gdip_DisposeImage(pBM), Gdip_DisposeImage(pNeedle)
; 5. timing: 100 full-screen grabs like Natro's loops
t := A_TickCount
Loop 100 {
    p := Gdip_BitmapFromScreen("0|0|1920|1080"), Gdip_DisposeImage(p)
}
log("100 x 1080p Gdip_BitmapFromScreen: " (A_TickCount - t) " ms")
t := A_TickCount
Loop 200
    PixelGetColor(5, 5)
log("200 x PixelGetColor: " (A_TickCount - t) " ms")
; 6. the game window Natro looks for
if hwnd := WinExist("Roblox ahk_exe RobloxPlayerBeta.exe") {
    WinGetClientPos(&wx, &wy, &ww, &wh, hwnd)
    WinActivate hwnd
    log("Roblox window " wx "," wy " " ww "x" wh " active=" (WinActive(hwnd) ? 1 : 0))
} else log("Roblox window missing")
; 7. input, the way Natro sends it
Send "{w down}"
Sleep 50
Send "{w up}"
Send "{sc039}"          ; space by scan code
Send "{PgUp}{Left}"     ; extended keys
MouseMove 960, 540
Click
Click "Right"
Send "{WheelDown 2}"
Send "{F16}"            ; not a game key: stays inside Wine
log("input sent")
Gdip_Shutdown(pToken)
ExitApp
