; Assistants outside Cadpad keep the MCP bridge running, and Windows does not
; replace a running program. It can be renamed, so an update moves it aside.
!macro NSIS_HOOK_PREINSTALL
  Delete "$INSTDIR\mcp\cadpad-mcp.old-*.exe"
  ${If} ${FileExists} "$INSTDIR\mcp\cadpad-mcp.exe"
    ClearErrors
    Delete "$INSTDIR\mcp\cadpad-mcp.exe"
    ${If} ${Errors}
      ClearErrors
      System::Call 'kernel32::GetTickCount() i .r0'
      Rename "$INSTDIR\mcp\cadpad-mcp.exe" "$INSTDIR\mcp\cadpad-mcp.old-$0.exe"
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  Delete /REBOOTOK "$INSTDIR\mcp\cadpad-mcp.old-*.exe"
  Delete /REBOOTOK "$INSTDIR\mcp\cadpad-mcp.exe"
!macroend
