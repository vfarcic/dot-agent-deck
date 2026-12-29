; What DOT Deck's Windows installer does about the programs that run from the
; files it installed: the app, and a daemon from its dot-agent-deck.exe
; (PRD #2829). docs/develop/desktop-gui-packaging.md ("What runs from the
; installed copy") is the description to keep in step with this file.
;
; Windows refuses to overwrite the file of a running program, and ending the
; daemon ends the agents under it. So nothing here ends a daemon:
;
; - Installing over a copy renames both programs aside, which Windows does allow
;   while they run, and puts the new ones at their names. The names are the ones
;   src/self_upgrade/replace_running.rs gives such a file, so the next start of
;   the app, the daemon or the TUI from this folder removes them. When the
;   installation fails, they are put back.
; - A silent or passive install, which asks nothing, therefore leaves an open app
;   open. The app's own update relies on it (src/self_upgrade/execute.rs,
;   `run_installer`): it runs this installer with /S /UPDATE, reads its exit code,
;   and restarts only when the user says so. Someone who runs the installer by hand
;   is asked to close the app, as before.
; - A file that was set aside stays while a daemon runs from it, which is how
;   the uninstaller knows of that daemon. Windows itself would delete it: the
;   daemon links its program under other names (src/telemetry/shim/windows.rs),
;   and of those Windows deletes one while the program runs. So every delete
;   here asks DeckCheckInUse first.
; - Uninstalling removes the logon task `daemon install` registered, when it runs
;   the CLI in this folder, and does not end what the task started.
; - Uninstalling asks first. The daemon then keeps its program, which its agents
;   run too, and what is left of the folder goes at the next sign-in.
;
; Tauri's installer.nsi includes this file above its own definitions and inserts
; the four NSIS_HOOK_* macros into its sections, so its defines and macros are
; usable inside them only.

!define DECK_CLI "dot-agent-deck.exe"
!define DECK_CLI_ASIDE "dot-agent-deck.old-*.exe"
!define DECK_APP "dot-agent-deck-desktop.exe"
!define DECK_APP_ASIDE "dot-agent-deck-desktop.old-*.exe"
!define DECK_RUNONCE "Software\Microsoft\Windows\CurrentVersion\RunOnce"
!define DECK_RUNONCE_VALUE "DOT Deck uninstall"

; The exit code for a file that could not be replaced (`SETUP_FILE_IN_USE` in
; src/self_upgrade/execute.rs).
!define DECK_EXIT_FILE_IN_USE 3

; The file names the previous dot-agent-deck.exe and app were renamed to, each
; empty when there was none, and the version Windows had listed.
Var DeckCliAside
Var DeckAppAside
Var DeckVersion

; An open handle to dot-agent-deck.exe, empty when the uninstaller holds none.
Var DeckKept

; Give the program "name" back the file it was before, over whatever part of a
; new one is there.
!macro DeckPutBack aside name
  ${If} ${aside} != ""
  ${AndIf} ${FileExists} "$INSTDIR\${aside}"
    Delete "$INSTDIR\${name}"
    Rename "$INSTDIR\${aside}" "$INSTDIR\${name}"
  ${EndIf}
!macroend

; Undo an installation that did not finish: both programs, never one of each
; version, and the version Windows lists.
!macro DeckRestore
  !insertmacro DeckPutBack $DeckCliAside "${DECK_CLI}"
  !insertmacro DeckPutBack $DeckAppAside "${DECK_APP}"
  ${If} $DeckVersion != ""
    WriteRegStr HKCU "${UNINSTKEY}" "DisplayVersion" $DeckVersion
  ${EndIf}
!macroend

; Say why the installation stops, and stop it.
!macro DeckFail message
  !insertmacro DeckRestore
  SetErrorLevel ${DECK_EXIT_FILE_IN_USE}
  ${If} ${Silent}
    !insertmacro WriteErrorToConsole "${message}$\n"
  ${ElseIf} $PassiveMode <> 1
    MessageBox MB_OK|MB_ICONSTOP "${message}"
  ${EndIf}
  Abort "${message}"
!macroend

; Cancel in the installer's own "cannot write this file" question, or a disk that
; is full, after the renames below.
Function .onInstFailed
  !insertmacro DeckRestore
FunctionEnd

; Rename the program "name" aside, as "stem" and the time, and set ${aside} to the
; new name.
!macro DeckSetAside aside name stem
  StrCpy ${aside} ""
  ${If} ${FileExists} "$INSTDIR\${name}"
    Push $0
    Push $1
    ; The time as 16 hexadecimal digits.
    System::Call 'kernel32::GetSystemTimeAsFileTime(*l .r0)'
    System::Call 'user32::wsprintfW(w .r1, w "%016I64x", l r0) i.?c'
    StrCpy ${aside} "${stem}.old-$1.exe"
    Pop $1
    Pop $0
    ClearErrors
    Rename "$INSTDIR\${name}" "$INSTDIR\${aside}"
    ${If} ${Errors}
      StrCpy ${aside} ""
      !insertmacro DeckFail "${PRODUCTNAME} could not replace $INSTDIR\${name}. Another program may have it open. Try again in a moment."
    ${EndIf}
  ${EndIf}
!macroend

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

; Delete the files that installs set aside and that "pattern" matches, except
; those a program runs from.
!macro DeckDeleteAsides pattern
  Push $0
  Push $1
  Push $2
  Push $3
  FindFirst $2 $3 "$INSTDIR\${pattern}"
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

  ; Tauri does this right after the hook. Done here first, so that Cancel leaves
  ; the installed copy as it was. Where nobody is asked, Tauri would close the app
  ; unasked: it is left open instead, and once it is renamed below, Tauri finds
  ; nothing running at its name.
  ${IfNot} ${Silent}
  ${AndIf} $PassiveMode <> 1
    !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"
  ${EndIf}

  ; Files earlier installs set aside, where nothing runs from them any more.
  !insertmacro DeckDeleteAsides "${DECK_CLI_ASIDE}"
  !insertmacro DeckDeleteAsides "${DECK_APP_ASIDE}"

  StrCpy $DeckAppAside ""
  ReadRegStr $DeckVersion HKCU "${UNINSTKEY}" "DisplayVersion"
  !insertmacro DeckSetAside $DeckCliAside "${DECK_CLI}" "dot-agent-deck"
  !insertmacro DeckSetAside $DeckAppAside "${DECK_APP}" "dot-agent-deck-desktop"
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ; A silent installer skips a file it cannot write and goes on.
  ${IfNot} ${FileExists} "$INSTDIR\${DECK_CLI}"
    !insertmacro DeckFail "${PRODUCTNAME} could not write $INSTDIR\${DECK_CLI}."
  ${EndIf}
  ${IfNot} ${FileExists} "$INSTDIR\${DECK_APP}"
    !insertmacro DeckFail "${PRODUCTNAME} could not write $INSTDIR\${DECK_APP}."
  ${EndIf}
  ; Installed: nothing to undo any more.
  StrCpy $DeckCliAside ""
  StrCpy $DeckAppAside ""
  StrCpy $DeckVersion ""
  ; Gone at once unless a daemon or the app runs from them.
  !insertmacro DeckDeleteAsides "${DECK_CLI_ASIDE}"
  !insertmacro DeckDeleteAsides "${DECK_APP_ASIDE}"
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  Push $0
  Push $1
  !insertmacro DeckDeleteAsides "${DECK_CLI_ASIDE}"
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

  ; An app that was updated and not restarted runs from the file that was set
  ; aside, where Tauri's own check after this hook does not look for it.
  Push $4
  Push $5
  FindFirst $4 $5 "$INSTDIR\${DECK_APP_ASIDE}"
  ${DoWhile} $5 != ""
    !insertmacro CheckIfAppIsRunning "$INSTDIR\$5" "${PRODUCTNAME}"
    FindNext $4 $5
  ${Loop}
  FindClose $4
  Pop $5
  Pop $4
  !insertmacro DeckDeleteAsides "${DECK_APP_ASIDE}"

  ; The CLI knows the task's name and whether it runs this very file. It only
  ; deletes the task. An uninstall that fails to do so goes on.
  ${If} $UpdateMode <> 1
    nsExec::Exec /TIMEOUT=30000 '"$INSTDIR\${DECK_CLI}" daemon uninstall --only-this-program'
    Pop $0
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
