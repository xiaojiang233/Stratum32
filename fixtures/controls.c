// Controls Showcase. Real USER32 child windows, menu commands and modal message boxes.
#include <windows.h>

enum {
    SHOW=101, RESET, UNAVAILABLE, CLOSE, SELECT_ALL, ABOUT,
    NAME=110, PASSWORD, REMEMBER, INFO=120, WARNING, ERROR_ICON, QUESTION,
    LEVEL=130, VERTICAL, STATUS
};
static HINSTANCE instance;
static WNDCLASSA wc;
static HWND name_field,password_field,remember,icons[4],level,vertical,status,show;

static HWND child(HWND parent, LPCSTR type, LPCSTR label, DWORD style,
                  int x, int y, int width, int height, int id) {
    return CreateWindowExA(0,type,label,WS_CHILD|WS_VISIBLE|style,x,y,width,height,
                           parent,(HMENU)(UINT_PTR)id,instance,NULL);
}

static HMENU menu_bar(void) {
    HMENU menu=CreateMenu(), file=CreatePopupMenu(), edit=CreatePopupMenu(), help=CreatePopupMenu();
    AppendMenuA(file,MF_STRING,SHOW,"Show message...");
    AppendMenuA(file,MF_STRING,RESET,"Reset");
    AppendMenuA(file,MF_SEPARATOR,0,NULL);
    AppendMenuA(file,MF_STRING,CLOSE,"Exit");
    AppendMenuA(edit,MF_STRING,SELECT_ALL,"Select all");
    AppendMenuA(help,MF_STRING,ABOUT,"About this sample...");
    AppendMenuA(menu,MF_POPUP,(UINT_PTR)file,"&File");
    AppendMenuA(menu,MF_POPUP,(UINT_PTR)edit,"&Edit");
    AppendMenuA(menu,MF_POPUP,(UINT_PTR)help,"&Help");
    return menu;
}

static void defaults(void) {
    SetWindowTextA(name_field,"Stratum32");
    SetWindowTextA(password_field,"example");
    SendMessageA(remember,BM_SETCHECK,BST_CHECKED,0);
    for(int i=0;i<4;i++) SendMessageA(icons[i],BM_SETCHECK,i==0,0);
    SetScrollPos(level,SB_CTL,42,TRUE);
    SetScrollPos(vertical,SB_CTL,25,TRUE);
    SetWindowTextA(status,"Ready");
    SetFocus(show);
}

static void controls(HWND win) {
    child(win,"BUTTON","User profile",BS_GROUPBOX,12,10,272,128,0);
    child(win,"STATIC","User name:",SS_LEFT,26,39,70,15,0);
    name_field=child(win,"EDIT","",WS_TABSTOP|WS_BORDER|ES_AUTOHSCROLL,101,34,168,22,NAME);
    child(win,"STATIC","Password:",SS_LEFT,26,69,70,15,0);
    password_field=child(win,"EDIT","",WS_TABSTOP|WS_BORDER|ES_PASSWORD,101,64,168,22,PASSWORD);
    remember=child(win,"BUTTON","Remember my name",WS_TABSTOP|BS_AUTOCHECKBOX,101,98,168,19,REMEMBER);
    child(win,"BUTTON","Message icon",BS_GROUPBOX,296,10,236,128,0);
    static const char *labels[4]={"Information","Warning","Error","Question"};
    for(int i=0;i<4;i++){
        DWORD style=BS_AUTORADIOBUTTON|WS_TABSTOP;
        if(!i) style|=WS_GROUP;
        icons[i]=child(win,"BUTTON",labels[i],style,312,32+24*i,170,18,INFO+i);
    }
    child(win,"BUTTON","Scroll bars",BS_GROUPBOX|WS_GROUP,12,149,520,66,0);
    child(win,"STATIC","Position:",SS_LEFT,26,178,60,15,0);
    level=child(win,"SCROLLBAR","",SBS_HORZ|WS_TABSTOP,98,175,382,17,LEVEL);
    vertical=child(win,"SCROLLBAR","",SBS_VERT|WS_TABSTOP,499,164,17,44,VERTICAL);
    SetScrollRange(level,SB_CTL,0,100,TRUE);
    SetScrollRange(vertical,SB_CTL,0,100,TRUE);
    show=child(win,"BUTTON","Show message...",BS_DEFPUSHBUTTON|WS_TABSTOP,12,230,118,25,SHOW);
    child(win,"BUTTON","Reset",BS_PUSHBUTTON|WS_TABSTOP,139,230,85,25,RESET);
    child(win,"BUTTON","Disabled",BS_PUSHBUTTON|WS_DISABLED,233,230,85,25,UNAVAILABLE);
    child(win,"BUTTON","Close",BS_PUSHBUTTON|WS_TABSTOP,447,230,85,25,CLOSE);
    status=child(win,"STATIC","Ready",SS_SUNKEN,3,271,367,21,STATUS);
    child(win,"STATIC","Win32  /  x86",SS_SUNKEN|SS_CENTER,372,271,94,21,0);
    child(win,"STATIC","Local",SS_SUNKEN|SS_RIGHT,468,271,73,21,0);
    defaults();
}

static LRESULT CALLBACK proc(HWND win,UINT msg,WPARAM wp,LPARAM lp){
    switch(msg) {
    case WM_CREATE:
        controls(win);
        return 0;
    case WM_COMMAND:
        switch(LOWORD(wp)){
        case SHOW: {
            UINT flags=MB_ICONINFORMATION;
            if(SendMessageA(icons[1],BM_GETCHECK,0,0)) flags=MB_ICONWARNING;
            if(SendMessageA(icons[2],BM_GETCHECK,0,0)) flags=MB_ICONERROR;
            if(SendMessageA(icons[3],BM_GETCHECK,0,0)) flags=MB_ICONQUESTION|MB_YESNO;
            int result=MessageBoxW(win,
                L"This message was created by a 32-bit Windows application running in Stratum32. Continue?",
                L"Controls Showcase",flags);
            SetWindowTextA(status,result==IDNO?"No selected":result==IDYES?"Yes selected":"Message dismissed");
            return 0;
        }
        case RESET: defaults(); return 0;
        case SELECT_ALL: SetFocus(name_field);SendMessageA(name_field,EM_SETSEL,0,-1);return 0;
        case ABOUT: MessageBoxA(win,"Controls Showcase\nClassic controls rendered by Stratum32.","About",MB_ICONINFORMATION);return 0;
        case CLOSE: DestroyWindow(win);return 0;
        case REMEMBER: SetWindowTextA(status,SendMessageA(remember,BM_GETCHECK,0,0)?"Remember name enabled":"Remember name disabled");return 0;
        case INFO: case WARNING: case ERROR_ICON: case QUESTION:
            SetWindowTextA(status,"Message icon changed");return 0;
        case NAME: case PASSWORD: SetWindowTextA(status,"Profile edited");return 0;
        }
        return 0;
    case WM_HSCROLL: case WM_VSCROLL:
        SetWindowTextA(status,msg==WM_HSCROLL?"Horizontal position changed":"Vertical position changed");
        return 0;
    case WM_PAINT: {
        PAINTSTRUCT ps;
        HDC dc=BeginPaint(win,&ps);
        RECT r;
        GetClientRect(win,&r);
        FillRect(dc,&r,GetSysColorBrush(COLOR_3DFACE));
        EndPaint(win,&ps);
        return 0;
    }
    case WM_DESTROY: PostQuitMessage(0);return 0;
    }
    return DefWindowProcA(win,msg,wp,lp);
}

void start(void) {
    instance=GetModuleHandleA(NULL);
    wc.hInstance=instance;
    wc.lpfnWndProc=proc;
    wc.lpszClassName="StratumShowcase";
    wc.hbrBackground=(HBRUSH)(COLOR_BTNFACE+1);
    wc.hCursor=LoadCursorA(NULL,MAKEINTRESOURCEA(32512));
    if(!RegisterClassA(&wc)) ExitProcess(1);
    HWND win=CreateWindowExA(0,wc.lpszClassName,"Controls Showcase",WS_OVERLAPPEDWINDOW,
          CW_USEDEFAULT,CW_USEDEFAULT,552,342,NULL,menu_bar(),instance,NULL);
    if(!win) ExitProcess(2);
    ShowWindow(win,SW_SHOW);
    UpdateWindow(win);
    MSG msg;
    while(GetMessageA(&msg,NULL,0,0)>0){
        TranslateMessage(&msg);
        DispatchMessageA(&msg);
    }
    ExitProcess((UINT)msg.wParam);
}
