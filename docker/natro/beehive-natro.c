/* beehive-natro: Natro Macro's side of BeeHive, inside Wine. One program, two names.
 *
 * As beehive-natro.exe <natro folder>, started by the hub with pipes on stdin and stdout:
 *   - starts Natro (AutoHotkey32.exe natro_macro.ahk) and exits when it does (its Stop reloads
 *     the script as a new process: that one is followed, not counted as an exit);
 *   - stdin, one command per line: start | pause | stop  (Natro's own remote-control messages);
 *   - stdout, one event per line: ready | game join <roblox:// link> | game stop | reload | exit <code> | error <text>.
 *
 * As RobloxPlayerBeta.exe [roblox:// link], which is what Natro starts, finds and closes:
 *   - shows the window Natro looks for ("Roblox", the size of the screen) and nothing else;
 *   - tells beehive-natro.exe about the link it was started with.
 * The game itself runs outside Wine. Patched Wine sends Natro's input to it and shows
 * Natro its picture (dlls/win32u/beehive.c), so this window never draws or reads anything.
 */
#include <windows.h>
#include <stdio.h>
#include <string.h>

#define BRIDGE_CLASS L"BeeHiveNatroBridge"
#define NATRO_REMOTE 0x5550 /* natro_macro.ahk nm_ForceLabel: 1 start, 2 pause, 3 stop */
#define WM_COMMAND_LINE (WM_APP + 1) /* a command from stdin: wParam as NATRO_REMOTE's */

/* ---- RobloxPlayerBeta.exe ---- */

static LRESULT CALLBACK game_proc( HWND hwnd, UINT msg, WPARAM wp, LPARAM lp )
{
    if (msg == WM_DESTROY) PostQuitMessage( 0 );
    return DefWindowProcW( hwnd, msg, wp, lp );
}

static int run_game( const wchar_t *link )
{
    WNDCLASSW wc = { .lpfnWndProc = game_proc, .hInstance = GetModuleHandleW( NULL ),
                     .lpszClassName = L"WINDOWSCLIENT" /* the Windows client's class */ };
    HWND bridge = FindWindowExW( HWND_MESSAGE, NULL, BRIDGE_CLASS, NULL );
    MSG msg;

    if (bridge && link && *link)
    {
        COPYDATASTRUCT data = { .dwData = 1, .cbData = (DWORD)((wcslen( link ) + 1) * sizeof(wchar_t)),
                                .lpData = (void *)link };
        SendMessageW( bridge, WM_COPYDATA, 0, (LPARAM)&data );
    }
    RegisterClassW( &wc );
    CreateWindowExW( 0, wc.lpszClassName, L"Roblox", WS_POPUP | WS_VISIBLE, 0, 0,
                     GetSystemMetrics( SM_CXSCREEN ), GetSystemMetrics( SM_CYSCREEN ),
                     NULL, NULL, wc.hInstance, NULL );
    while (GetMessageW( &msg, NULL, 0, 0 ) > 0) DispatchMessageW( &msg );
    return 0;
}

/* ---- beehive-natro.exe ---- */

static void emit( const char *line )
{
    fputs( line, stdout );
    fputc( '\n', stdout );
    fflush( stdout );
}

static BOOL CALLBACK find_natro( HWND hwnd, LPARAM found )
{
    wchar_t title[MAX_PATH];
    GetWindowTextW( hwnd, title, MAX_PATH );
    /* the main script's hidden window: "<folder>\submacros\natro_macro.ahk - AutoHotkey v2..." */
    if (wcsstr( title, L"\\natro_macro.ahk - AutoHotkey" ))
    {
        *(HWND *)found = hwnd;
        return FALSE;
    }
    return TRUE;
}

static LRESULT CALLBACK bridge_proc( HWND hwnd, UINT msg, WPARAM wp, LPARAM lp )
{
    if (msg == WM_COPYDATA)
    {
        const COPYDATASTRUCT *data = (const COPYDATASTRUCT *)lp;
        char link[1024];
        if (data->dwData == 1 && data->cbData >= sizeof(wchar_t) &&
            WideCharToMultiByte( CP_UTF8, 0, data->lpData, (int)(data->cbData / sizeof(wchar_t)),
                                 link, sizeof(link), NULL, NULL ))
        {
            char line[1100];
            link[sizeof(link) - 1] = 0;
            /* one line per event: a link with a line break in it is no link */
            if (!strpbrk( link, "\r\n" ))
            {
                snprintf( line, sizeof(line), "game join %s", link );
                emit( line );
            }
        }
        return TRUE;
    }
    if (msg == WM_COMMAND_LINE)
    {
        HWND natro = NULL;
        EnumWindows( find_natro, (LPARAM)&natro );
        if (natro) PostMessageW( natro, NATRO_REMOTE, wp, 0 );
        else emit( "error natro has no window yet" );
        return 0;
    }
    return DefWindowProcW( hwnd, msg, wp, lp );
}

/* stdin: a thread reads whole lines and hands each command to the window thread */
static DWORD WINAPI read_commands( void *bridge )
{
    static const char *const verbs[] = { NULL, "start", "pause", "stop" };
    HANDLE in = GetStdHandle( STD_INPUT_HANDLE );
    char buf[256];
    DWORD len = 0, got;
    char *nl;
    int i;

    while (ReadFile( in, buf + len, sizeof(buf) - 1 - len, &got, NULL ) && got)
    {
        len += got;
        buf[len] = 0;
        while ((nl = strchr( buf, '\n' )))
        {
            *nl = 0;
            if (nl > buf && nl[-1] == '\r') nl[-1] = 0;
            for (i = 1; i <= 3; i++)
                if (!strcmp( buf, verbs[i] )) PostMessageW( bridge, WM_COMMAND_LINE, i, 0 );
            len -= (DWORD)(nl + 1 - buf);
            memmove( buf, nl + 1, len + 1 );
        }
        if (len == sizeof(buf) - 1) len = 0; /* a line too long to be a command */
    }
    return 0; /* the hub closed our stdin: it stops us itself */
}

/* The process behind Natro's window once it is back, waiting up to 30 s; NULL if it isn't. */
static HANDLE follow_reload( void )
{
    int i;
    for (i = 0; i < 300; i++)
    {
        HWND natro = NULL;
        DWORD pid = 0;
        HANDLE process;

        EnumWindows( find_natro, (LPARAM)&natro );
        if (natro && GetWindowThreadProcessId( natro, &pid ) &&
            (process = OpenProcess( SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid )))
        {
            if (WaitForSingleObject( process, 0 ) == WAIT_TIMEOUT) return process;
            CloseHandle( process );
        }
        Sleep( 100 );
    }
    return NULL;
}

static int run_bridge( const wchar_t *folder )
{
    WNDCLASSW wc = { .lpfnWndProc = bridge_proc, .hInstance = GetModuleHandleW( NULL ),
                     .lpszClassName = BRIDGE_CLASS };
    STARTUPINFOW si = { .cb = sizeof(si) };
    PROCESS_INFORMATION pi;
    wchar_t cmd[2 * MAX_PATH + 32];
    HWND bridge;
    char line[32];
    DWORD code = 0;
    BOOL game = FALSE;
    MSG msg;

    RegisterClassW( &wc );
    if (!(bridge = CreateWindowExW( 0, BRIDGE_CLASS, NULL, 0, 0, 0, 0, 0, HWND_MESSAGE, NULL, wc.hInstance, NULL )))
        return 1;

    swprintf( cmd, ARRAYSIZE(cmd), L"\"%ls\\submacros\\AutoHotkey32.exe\" \"%ls\\submacros\\natro_macro.ahk\"",
              folder, folder );
    if (!CreateProcessW( NULL, cmd, NULL, NULL, FALSE, 0, NULL, folder, &si, &pi ))
    {
        emit( "exit start-failed" );
        return 1;
    }
    CloseHandle( pi.hThread );
    CloseHandle( CreateThread( NULL, 0, read_commands, bridge, 0, NULL ) );
    emit( "ready" );

    for (;;)
    {
        /* wake for window messages, Natro exiting, or every 200 ms to look at the game window */
        DWORD wait = MsgWaitForMultipleObjects( 1, &pi.hProcess, FALSE, 200, QS_ALLINPUT );
        BOOL now;

        if (wait == WAIT_OBJECT_0)
        {
            /* Natro's Stop reloads the script: a new process with the same window shows up */
            HANDLE next = follow_reload();
            if (!next) break;
            CloseHandle( pi.hProcess );
            pi.hProcess = next;
            emit( "reload" );
            continue;
        }
        while (PeekMessageW( &msg, NULL, 0, 0, PM_REMOVE )) DispatchMessageW( &msg );
        /* Natro closed "Roblox" (WinClose, ProcessClose): the game should stop */
        now = FindWindowW( L"WINDOWSCLIENT", L"Roblox" ) != NULL;
        if (game && !now) emit( "game stop" );
        game = now;
    }
    GetExitCodeProcess( pi.hProcess, &code );
    snprintf( line, sizeof(line), "exit %lu", code );
    emit( line );
    return 0;
}

int wmain( int argc, wchar_t **argv )
{
    wchar_t self[MAX_PATH];
    const wchar_t *name;

    GetModuleFileNameW( NULL, self, MAX_PATH );
    name = wcsrchr( self, L'\\' ) ? wcsrchr( self, L'\\' ) + 1 : self;
    if (!_wcsicmp( name, L"RobloxPlayerBeta.exe" )) return run_game( argc > 1 ? argv[1] : NULL );
    if (argc < 2)
    {
        fputs( "usage: beehive-natro.exe <natro folder>\n", stderr );
        return 2;
    }
    return run_bridge( argv[1] );
}
