; What DOT Deck's Windows installer does about a daemon that runs from the
; dot-agent-deck.exe it installed (PRD #2829). docs/develop/desktop-gui-packaging.md
; ("A daemon that runs from the installed copy") is the description to keep in
; step with this file.
;
; Windows refuses to overwrite the file of a running program, and ending the
; daemon ends the agents under it. So nothing here ends a daemon:
;
; - Installing over a copy renames dot-agent-deck.exe aside, which Windows does
;   allow while it runs, and puts the new one at its name. The name is the one
;   src/self_upgrade/replace_running.rs gives such a file, so the next start of
;   the daemon or the TUI from this folder removes it.
; - A file that was set aside stays while a daemon runs from it, which is how
;   the uninstaller knows of that daemon. Windows itself would delete it: the
;   daemon links its program under other names (src/telemetry/shim/windows.rs),
;   and of those Windows deletes one while the program runs. So every delete
;   here asks DeckCheckInUse first.
; - Uninstalling asks first. The daemon then keeps its program, which its agents
;   run too, and what is left of the folder goes at the next sign-in.
;
; Tauri's installer.nsi includes this file above its own definitions and inserts
; the four NSIS_HOOK_* macros into its sections, so its defines and macros are
; usable inside them only.

!define DECK_CLI "dot-agent-deck.exe"
!define DECK_CLI_ASIDE "dot-agent-deck.old-*.exe"
!define DECK_RUNONCE "Software\Microsoft\Windows\CurrentVersion\RunOnce"
!define DECK_RUNONCE_VALUE "DOT Deck uninstall"

; The file name the previous dot-agent-deck.exe was renamed to, empty when
; there was none.
Var DeckAside

; An open handle to dot-agent-deck.exe, empty when the uninstaller holds none.
Var DeckKept

; Put the previous dot-agent-deck.exe back when the new one did not arrive.
!macro DeckRestoreCli
  ${If} $DeckAside != ""
  ${AndIfNot} ${FileExists} "$INSTDIR\${DECK_CLI}"
    Rename "$INSTDIR\$DeckAside" "$INSTDIR\${DECK_CLI}"
  ${EndIf}
!macroend

; Say why the installation stops, and stop it.
!macro DeckFail message
  !insertmacro DeckRestoreCli
  ${If} ${Silent}
    !insertmacro WriteErrorToConsole "${message}$\n"
  ${ElseIf} $PassiveMode <> 1
    MessageBox MB_OK|MB_ICONSTOP "${message}"
  ${EndIf}
  Abort "${message}"
!macroend

; Cancel in the installer's own "cannot write this file" question, after the
; rename below.
Function .onInstFailed
  !insertmacro DeckRestoreCli
FunctionEnd

; Sets the error flag when a program runs from ${file}, which Windows then
; does not open for writing. Three tries, because a virus scanner holds a file
; for a moment. Uses $0 and $1.
!macro DeckCheckInUse file
  ClearErrors
  ${If} ${FileExists} "${file}"
    ${For} $1 1 3
      ClearErrors
      FileOpen $0 "${file}" a
      ${IfNot} ${Errors}
        FileClose $0
        ClearErrors
        ${ExitFor}
      ${EndIf}
      Sleep 300
      SetErrors
    ${Next}
  ${EndIf}
!macroend

; Delete the files installs set aside, except those a program runs from.
!macro DeckDeleteAsides
  Push $0
  Push $1
  Push $2
  Push $3
  FindFirst $2 $3 "$INSTDIR\${DECK_CLI_ASIDE}"
  ${DoWhile} $3 != ""
    !insertmacro DeckCheckInUse "$INSTDIR\$3"
    ${IfNot} ${Errors}
      Delete "$INSTDIR\$3"
    ${EndIf}
    FindNext $2 $3
  ${Loop}
  FindClose $2
  Pop $3
  Pop $2
  Pop $1
  Pop $0
!macroend

!macro NSIS_HOOK_PREINSTALL
  ; What an earlier uninstall left for the next sign-in is in use again.
  DeleteRegValue HKCU "${DECK_RUNONCE}" "${DECK_RUNONCE_VALUE}"

  ; Tauri asks this right after the hook. Asked here first, so that Cancel
  ; leaves the installed copy as it was.
  !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"

  ; Files earlier installs set aside, where nothing runs from them any more.
  !insertmacro DeckDeleteAsides

  StrCpy $DeckAside ""
  ${If} ${FileExists} "$INSTDIR\${DECK_CLI}"
    Push $0
    Push $1
    ; The time as 16 hexadecimal digits.
    System::Call 'kernel32::GetSystemTimeAsFileTime(*l .r0)'
    System::Call 'user32::wsprintfW(w .r1, w "%016I64x", l r0) i.?c'
    StrCpy $DeckAside "dot-agent-deck.old-$1.exe"
    Pop $1
    Pop $0
    ClearErrors
    Rename "$INSTDIR\${DECK_CLI}" "$INSTDIR\$DeckAside"
    ${If} ${Errors}
      StrCpy $DeckAside ""
      !insertmacro DeckFail "${PRODUCTNAME} could not replace $INSTDIR\${DECK_CLI}. Another program may have it open. Try again in a moment."
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ; A silent installer skips a file it cannot write and goes on.
  ${IfNot} ${FileExists} "$INSTDIR\${DECK_CLI}"
    !insertmacro DeckFail "${PRODUCTNAME} could not write $INSTDIR\${DECK_CLI}."
  ${EndIf}
  ; Gone at once unless a daemon runs from it.
  !insertmacro DeckDeleteAsides
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  Push $0
  Push $1
  !insertmacro DeckDeleteAsides
  !insertmacro DeckCheckInUse "$INSTDIR\${DECK_CLI}"
  ${If} ${Errors}
  ${OrIf} ${FileExists} "$INSTDIR\${DECK_CLI_ASIDE}"
    ${IfNot} ${Silent}
    ${AndIf} $PassiveMode <> 1
    ${AndIf} $UpdateMode <> 1
    ${AndIf} ${Cmd} `MessageBox MB_OKCANCEL|MB_ICONEXCLAMATION|MB_DEFBUTTON2 "${PRODUCTNAME}'s daemon is still running, and your agents run in it.$\n$\nUninstalling does not stop them. They run until you sign out of Windows, and the files they use are removed the next time you sign in.$\n$\nTo stop them first, choose Cancel, open ${PRODUCTNAME} and stop the daemon there.$\n$\nUninstall now?" IDCANCEL`
      ; 1 is what the installer's reinstall page reads as "cancelled".
      SetErrorLevel 1
      Quit
    ${EndIf}
    ; The daemon may run from a file that was set aside, with nothing running
    ; from dot-agent-deck.exe itself. Its agents call that name, so it has to
    ; stay as well: Windows does not delete a file that is open like this.
    ClearErrors
    FileOpen $DeckKept "$INSTDIR\${DECK_CLI}" r
    ${If} ${Errors}
      StrCpy $DeckKept ""
    ${EndIf}
  ${EndIf}
  Pop $1
  Pop $0
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $DeckKept != ""
    FileClose $DeckKept
  ${EndIf}
  ; Tauri's section has tried to delete dot-agent-deck.exe. What is still there
  ; is in use. A user without administrator rights cannot ask Windows to delete
  ; it at the next restart, so a command does it at the next sign-in, unless the
  ; app was installed again by then.
  ${If} ${FileExists} "$INSTDIR\${DECK_CLI}"
  ${OrIf} ${FileExists} "$INSTDIR\${DECK_CLI_ASIDE}"
    Push $0
    Push $1
    StrCpy $0 `cmd.exe /d /c cd /d "$INSTDIR" && if not exist uninstall.exe (del /q ${DECK_CLI} ${DECK_CLI_ASIDE} & cd .. & rmdir "$INSTDIR")`
    StrLen $1 $0
    ; Windows runs no longer command from this key. The files then stay.
    ${If} $1 <= 260
      WriteRegStr HKCU "${DECK_RUNONCE}" "${DECK_RUNONCE_VALUE}" $0
    ${EndIf}
    Pop $1
    Pop $0
  ${EndIf}
!macroend
