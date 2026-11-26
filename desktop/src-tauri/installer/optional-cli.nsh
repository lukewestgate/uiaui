!include "nsDialogs.nsh"
!include "LogicLib.nsh"
!define UIA_CLI_SOURCE "${__FILEDIR__}\..\binaries\uiaui.exe"
!define UIA_PATH_SCRIPT "${__FILEDIR__}\manage-cli-path.ps1"
!define UIA_CLI_REGISTRY "Software\UIAInspector\OptionalCli"

Var UiaCliChoice
Var UiaCliCheckbox
Page custom UiaShowCliPage UiaLeaveCliPage

Function UiaReadCliChoice
  ClearErrors
  ReadRegDWORD $UiaCliChoice HKCU "${UIA_CLI_REGISTRY}" "Selected"
  ${If} ${Errors}
    StrCpy $UiaCliChoice 0
  ${EndIf}
  ${GetParameters} $R0
  ClearErrors
  ${GetOptions} $R0 "/CLI" $R1
  ${IfNot} ${Errors}
    StrCpy $UiaCliChoice 1
  ${EndIf}
FunctionEnd

Function UiaShowCliPage
  ${If} $UiaCliChoice == ""
    Call UiaReadCliChoice
  ${EndIf}
  nsDialogs::Create 1018
  Pop $0
  ${If} $0 == error
    Abort
  ${EndIf}
  ${NSD_CreateLabel} 0 0 100% 28u "Choose components$\r$\nUIA Inspector will install the desktop app."
  Pop $0
  ${NSD_CreateCheckbox} 0 34u 100% 14u "Install command-line tool"
  Pop $UiaCliCheckbox
  ${NSD_SetState} $UiaCliCheckbox $UiaCliChoice
  ${NSD_CreateLabel} 10u 53u 92% 30u "Adds uiaui to your user PATH for new terminals."
  Pop $0
  nsDialogs::Show
FunctionEnd

Function UiaLeaveCliPage
  ${NSD_GetState} $UiaCliCheckbox $UiaCliChoice
FunctionEnd

!macro UiaUpdateCliPath MODE
  InitPluginsDir
  SetOutPath "$PLUGINSDIR"
  File /oname=uiaui-cli-path.ps1 "${UIA_PATH_SCRIPT}"
  ExecWait '"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$PLUGINSDIR\uiaui-cli-path.ps1" -Mode ${MODE} -Directory "$INSTDIR\cli"' $R8
  SetOutPath "$INSTDIR"
  ${If} $R8 != 0
    DetailPrint "Could not update the command-line tool on your user PATH."
    MessageBox MB_OK|MB_ICONEXCLAMATION "Could not update the command-line tool on your user PATH." /SD IDOK
    SetErrorLevel 1
  ${Else}
    SendMessage 0xffff 0x001a 0 "STR:Environment" /TIMEOUT=1500
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ${If} $UiaCliChoice == ""
    Call UiaReadCliChoice
  ${EndIf}
  ${If} $UiaCliChoice == 1
    SetOutPath "$INSTDIR\cli"
    File /oname=uiaui.exe "${UIA_CLI_SOURCE}"
    !insertmacro UiaUpdateCliPath add
    WriteRegDWORD HKCU "${UIA_CLI_REGISTRY}" "Selected" 1
  ${Else}
    ReadRegDWORD $R9 HKCU "${UIA_CLI_REGISTRY}" "Selected"
    ${If} $R9 == 1
      Delete "$INSTDIR\cli\uiaui.exe"
      RMDir "$INSTDIR\cli"
      !insertmacro UiaUpdateCliPath remove
    ${EndIf}
    WriteRegDWORD HKCU "${UIA_CLI_REGISTRY}" "Selected" 0
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ${GetParameters} $R0
  ClearErrors
  ${GetOptions} $R0 "/UPDATE" $R1
  ${If} ${Errors}
    ReadRegDWORD $R9 HKCU "${UIA_CLI_REGISTRY}" "Selected"
    ${If} $R9 == 1
      Delete "$INSTDIR\cli\uiaui.exe"
      RMDir "$INSTDIR\cli"
      !insertmacro UiaUpdateCliPath remove
    ${EndIf}
    DeleteRegValue HKCU "${UIA_CLI_REGISTRY}" "Selected"
    DeleteRegKey /ifempty HKCU "${UIA_CLI_REGISTRY}"
    SetOutPath "$TEMP"
    RMDir "$INSTDIR"
  ${EndIf}
!macroend
