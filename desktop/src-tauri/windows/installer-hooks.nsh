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
;   and of those Windows deletes one while the program runs. So a file a daemon
;   may run from is deleted only after DeckCheckInUse.
; - Uninstalling removes the logon task `daemon install` registered, when it runs
;   the CLI in this folder, and does not end what the task started.
; - Uninstalling removes the hooks that agents run this folder's CLI with, and
;   leaves those of another copy. It does so after the last question, so that
;   Cancel leaves them. When it cannot remove them all, it goes on and says so at
;   its end.
; - Uninstalling asks first. The daemon then keeps its program, which its agents
;   run too, and what is left of the folder goes at the next sign-in.
; - The command that does so names the folder, and cmd.exe reads part of a name
;   such as %TEMP% as a variable. A folder it cannot name exactly is refused when
;   installing, and nothing is left for the sign-in when uninstalling from one.
; - conpty.dll and OpenConsole.exe, Microsoft's console that the deck runs its
;   panes in, are held open by a daemon and its panes too. Installing sets them
;   aside like the programs. Uninstalling sets aside what it cannot delete: the
;   daemon then goes on with Windows' own console. Set aside, they have names the
;   clean-up command already covers, so they make it no longer.
; - Any other file that something holds open, as a virus scanner does for a
;   moment, is tried again for a short time, and then goes the same way.
;
; Tauri's installer.nsi includes this file above its own definitions and inserts
; the four NSIS_HOOK_* macros into its sections, so its defines and macros are
; usable inside them only.

!define DECK_CLI "dot-agent-deck.exe"
!define DECK_CLI_ASIDE "dot-agent-deck.old-*.exe"
; Matches DECK_CLI_ASIDE, DECK_APP_ASIDE and DECK_CONSOLE_ASIDE.
!define DECK_ANY_ASIDE "dot-agent-deck*.old-*.exe"
!define DECK_APP "dot-agent-deck-desktop.exe"
!define DECK_APP_ASIDE "dot-agent-deck-desktop.old-*.exe"
; The deck uses the two only together (vendor/portable-pty/src/win/psuedocon.rs).
!define DECK_CONPTY "conpty.dll"
!define DECK_CONSOLE "OpenConsole.exe"
; The licence they come with, which nothing holds open.
!define DECK_CONSOLE_LICENSE "conpty-LICENSE.txt"
; Their stems are in `stem` in src/self_upgrade/replace_running.rs too.
!define DECK_CONPTY_STEM "dot-agent-deck-conpty"
!define DECK_CONSOLE_STEM "dot-agent-deck-console"
; Matches both of them while they are set aside.
!define DECK_CONSOLE_ASIDE "dot-agent-deck-con*.old-*.exe"
!define DECK_RUNONCE "Software\Microsoft\Windows\CurrentVersion\RunOnce"
!define DECK_RUNONCE_VALUE "DOT Deck uninstall"
; Windows runs no longer command from that key.
!define DECK_RUNONCE_MAX 260

; The exit code for a file that could not be replaced (`SETUP_FILE_IN_USE` in
; src/self_upgrade/execute.rs).
!define DECK_EXIT_FILE_IN_USE 3
; The exit code for a folder DOT Deck does not install into.
!define DECK_EXIT_FOLDER 4

; The file names the previous programs and console files were renamed to, each
; empty when there was none, and the version Windows had listed under the key.
Var DeckCliAside
Var DeckAppAside
Var DeckConptyAside
Var DeckConsoleAside
; 1 once all of them were renamed, so that a file at one of their names is new.
Var DeckAllAside
Var DeckVersion
Var DeckVersionKey

; An open handle to dot-agent-deck.exe, empty when the uninstaller holds none.
Var DeckKept

; 1 when the uninstaller found a daemon that runs from this folder.
Var DeckRunning

; What the uninstaller has to say at its end, each part after an empty line, or
; empty when that is nothing.
Var DeckSay

; Set ${result} to the command that deletes ${files}, names in this folder, and
; then the folder when nothing else is in it, provided that ${guard} holds. It
; becomes empty when cmd.exe would not reach exactly this folder: one with a %,
; one without a drive letter, and one whose command Windows would not run for its
; length. Uses ${char} and ${index}.
!macro DeckCleanUpCommand result char index guard files
  ${GetFileName} "$INSTDIR" ${result}
  ; /v:off, because the user can have cmd.exe read !NAME! as a variable too.
  StrCpy ${result} `cmd.exe /d /v:off /c cd /d "$INSTDIR" && ${guard}(${files}cd .. & rd "${result}")`
  StrLen ${index} ${result}
  ${If} ${index} > ${DECK_RUNONCE_MAX}
    StrCpy ${result} ""
  ${EndIf}
  StrCpy ${char} $INSTDIR 1 1
  ${If} ${char} != ":"
    StrCpy ${result} ""
  ${EndIf}
  StrCpy ${index} 0
  ${Do}
    StrCpy ${char} $INSTDIR 1 ${index}
    ${If} ${char} == "%"
      StrCpy ${result} ""
    ${EndIf}
    IntOp ${index} ${index} + 1
  ${LoopUntil} ${char} == ""
!macroend

; Give the program "name" back the file it was before, over whatever part of a
; new one is there.
!macro DeckPutBack aside name
  ${If} ${aside} != ""
  ${AndIf} ${FileExists} "$INSTDIR\${aside}"
    Delete "$INSTDIR\${name}"
    Rename "$INSTDIR\${aside}" "$INSTDIR\${name}"
  ${EndIf}
!macroend

; DeckPutBack for a file an earlier version may not have had: then the new one
; goes, which may be half written.
!macro DeckPutBackOrDelete aside name
  ${If} ${aside} == ""
  ${AndIf} $DeckAllAside = 1
    Delete "$INSTDIR\${name}"
  ${EndIf}
  !insertmacro DeckPutBack ${aside} "${name}"
!macroend

; Undo an installation that did not finish: every program and console file, never
; one of each version, and the version Windows lists.
!macro DeckRestore
  !insertmacro DeckPutBack $DeckCliAside "${DECK_CLI}"
  !insertmacro DeckPutBack $DeckAppAside "${DECK_APP}"
  !insertmacro DeckPutBackOrDelete $DeckConptyAside "${DECK_CONPTY}"
  !insertmacro DeckPutBackOrDelete $DeckConsoleAside "${DECK_CONSOLE}"
  ${If} $DeckVersion != ""
    WriteRegStr HKCU $DeckVersionKey "DisplayVersion" $DeckVersion
  ${EndIf}
!macroend

; Say why the installation stops, and stop it with the exit code ${code}.
!macro DeckFail code message
  !insertmacro DeckRestore
  SetErrorLevel ${code}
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

; Rename the file "name" aside, as "stem" and the time, and set ${aside} to the
; new name, or to nothing, with the error flag set, when Windows refuses.
!macro DeckRenameAside aside name stem
  StrCpy ${aside} ""
  ClearErrors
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
      SetErrors
    ${EndIf}
  ${EndIf}
!macroend

; DeckRenameAside, or the end of the installation.
!macro DeckSetAside aside name stem
  !insertmacro DeckRenameAside ${aside} "${name}" "${stem}"
  ${If} ${Errors}
    !insertmacro DeckFail ${DECK_EXIT_FILE_IN_USE} "${PRODUCTNAME} could not replace $INSTDIR\${name}. Another program may have it open. Try again in a moment."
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
  ; Refused before anything is changed: the longest command an uninstall of this
  ; folder may have to leave. Tauri has made the folder by now.
  !insertmacro DeckCleanUpCommand $R0 $R1 $R2 "if not exist ${DECK_APP} " "del /q uninstall.exe ${DECK_CLI} ${DECK_ANY_ASIDE} & "
  ${If} $R0 == ""
    SetOutPath "$TEMP"
    RMDir "$INSTDIR"
    !insertmacro DeckFail ${DECK_EXIT_FOLDER} "${PRODUCTNAME} cannot be installed in $INSTDIR, because it could not be removed from there completely. Choose a folder on a drive with a letter, with a shorter path and without a % in it."
  ${EndIf}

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
  !insertmacro DeckDeleteAsides "${DECK_CONSOLE_ASIDE}"

  StrCpy $DeckAllAside 0
  StrCpy $DeckAppAside ""
  StrCpy $DeckConptyAside ""
  StrCpy $DeckConsoleAside ""
  ; Kept, because Tauri defines it below .onInstFailed, which needs it too.
  StrCpy $DeckVersionKey "${UNINSTKEY}"
  ReadRegStr $DeckVersion HKCU $DeckVersionKey "DisplayVersion"
  !insertmacro DeckSetAside $DeckCliAside "${DECK_CLI}" "dot-agent-deck"
  !insertmacro DeckSetAside $DeckAppAside "${DECK_APP}" "dot-agent-deck-desktop"
  !insertmacro DeckSetAside $DeckConptyAside "${DECK_CONPTY}" "${DECK_CONPTY_STEM}"
  !insertmacro DeckSetAside $DeckConsoleAside "${DECK_CONSOLE}" "${DECK_CONSOLE_STEM}"
  StrCpy $DeckAllAside 1
!macroend

!macro DeckCheckWritten name
  ${IfNot} ${FileExists} "$INSTDIR\${name}"
    !insertmacro DeckFail ${DECK_EXIT_FILE_IN_USE} "${PRODUCTNAME} could not write $INSTDIR\${name}."
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ; A silent installer skips a file it cannot write and goes on.
  !insertmacro DeckCheckWritten "${DECK_CLI}"
  !insertmacro DeckCheckWritten "${DECK_APP}"
  !insertmacro DeckCheckWritten "${DECK_CONPTY}"
  !insertmacro DeckCheckWritten "${DECK_CONSOLE}"
  ; Installed: nothing to undo any more.
  StrCpy $DeckAllAside 0
  StrCpy $DeckConptyAside ""
  StrCpy $DeckConsoleAside ""
  StrCpy $DeckCliAside ""
  StrCpy $DeckAppAside ""
  StrCpy $DeckVersion ""
  ; Gone at once unless a daemon or the app runs from them.
  !insertmacro DeckDeleteAsides "${DECK_CLI_ASIDE}"
  !insertmacro DeckDeleteAsides "${DECK_APP_ASIDE}"
  !insertmacro DeckDeleteAsides "${DECK_CONSOLE_ASIDE}"
!macroend

; Add "name", a file name or a pattern, to ${list} when the folder has such a file.
!macro DeckAddLeft list name
  ${If} ${FileExists} "$INSTDIR\${name}"
    StrCpy ${list} "${list} ${name}"
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  StrCpy $DeckRunning 0
  StrCpy $DeckSay ""
  Push $0
  Push $1
  !insertmacro DeckDeleteAsides "${DECK_CLI_ASIDE}"
  !insertmacro DeckCheckInUse "$INSTDIR\${DECK_CLI}"
  ${If} ${Errors}
  ${OrIf} ${FileExists} "$INSTDIR\${DECK_CLI_ASIDE}"
    StrCpy $DeckRunning 1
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

  ; Tauri does this right after the hook. Done here first, because Cancel ends the
  ; uninstaller, and what comes next cannot be undone.
  !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"

  ; The CLI knows the task's name and whether it runs this very file. It only
  ; deletes the task. It also knows each agent's hooks, and whose they are: left
  ; behind, they would name a file that is gone, and the agent would report an
  ; error for each. An uninstall that fails to do either goes on.
  ${If} $UpdateMode <> 1
    nsExec::Exec /TIMEOUT=30000 '"$INSTDIR\${DECK_CLI}" hooks uninstall --only-this-program'
    Pop $0
    ${If} $0 != 0
    ${AndIfNot} ${Silent}
      StrCpy $DeckSay "$\n$\nSome of the hooks that ${PRODUCTNAME} added to your agents' settings could not be removed, and those agents may now report an error for each. In the settings files of Claude Code, OpenCode, Codex and Antigravity, delete the entries that run $INSTDIR\${DECK_CLI}."
    ${EndIf}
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
  Push $0
  Push $1
  Push $2
  Push $3
  Push $4
  Push $5
  ; Tauri's section has tried once to delete each file and then the folder. What
  ; is still there was open in another program, often only for a moment, so it is
  ; tried again for about five seconds. $0 becomes what is left of DOT Deck's
  ; files, $1 the part of it that a daemon does not hold, and $4 is 1 while there
  ; is something to clean up.
  ${For} $2 1 20
    Delete "$INSTDIR\${DECK_APP}"
    Delete "$INSTDIR\${DECK_APP_ASIDE}"
    Delete "$INSTDIR\uninstall.exe"
    Delete "$INSTDIR\${DECK_CONSOLE_LICENSE}"
    ; Windows deletes neither of the two while it is in use, under any name.
    Delete "$INSTDIR\${DECK_CONPTY}"
    Delete "$INSTDIR\${DECK_CONSOLE}"
    !insertmacro DeckRenameAside $3 "${DECK_CONPTY}" "${DECK_CONPTY_STEM}"
    !insertmacro DeckRenameAside $3 "${DECK_CONSOLE}" "${DECK_CONSOLE_STEM}"
    Delete "$INSTDIR\${DECK_CONSOLE_ASIDE}"
    ; Its other names are there only while a daemon runs.
    ${If} $DeckRunning <> 1
      Delete "$INSTDIR\${DECK_CLI}"
    ${EndIf}
    RMDir "$INSTDIR"

    StrCpy $1 ""
    !insertmacro DeckAddLeft $1 "uninstall.exe"
    !insertmacro DeckAddLeft $1 "${DECK_APP}"
    !insertmacro DeckAddLeft $1 "${DECK_APP_ASIDE}"
    !insertmacro DeckAddLeft $1 "${DECK_CONPTY}"
    !insertmacro DeckAddLeft $1 "${DECK_CONSOLE}"
    !insertmacro DeckAddLeft $1 "${DECK_CONSOLE_LICENSE}"
    StrCpy $0 $1
    !insertmacro DeckAddLeft $0 "${DECK_CLI}"
    !insertmacro DeckAddLeft $0 "${DECK_CLI_ASIDE}"
    !insertmacro DeckAddLeft $0 "${DECK_CONSOLE_ASIDE}"
    StrCpy $4 1
    ${If} $0 == ""
      ; Only the folder is left, if anything. Files in it are not DOT Deck's,
      ; and they stay. $5 ends as the first of them.
      FindFirst $3 $5 "$INSTDIR\*.*"
      ${Do}
        ${If} $5 != "."
        ${AndIf} $5 != ".."
          ${ExitDo}
        ${EndIf}
        FindNext $3 $5
      ${Loop}
      FindClose $3
      ${If} $5 != ""
      ${OrIfNot} ${FileExists} "$INSTDIR"
        StrCpy $4 0
        ${ExitFor}
      ${EndIf}
    ${ElseIf} $1 == ""
    ${AndIf} $DeckRunning = 1
      ${ExitFor}
    ${EndIf}
    Sleep 250
  ${Next}

  ; A user without administrator rights cannot ask Windows to delete the rest at
  ; the next restart, so a command does it at the next sign-in, unless the app
  ; was installed again by then. Installing removes the command
  ; (NSIS_HOOK_PREINSTALL). It also looks for a file that an installed copy has
  ; and this folder has not, when there is one.
  ${If} $4 = 1
    StrCpy $2 ""
    ${IfNot} ${FileExists} "$INSTDIR\uninstall.exe"
      StrCpy $2 "if not exist uninstall.exe "
    ${ElseIfNot} ${FileExists} "$INSTDIR\${DECK_APP}"
      StrCpy $2 "if not exist ${DECK_APP} "
    ${EndIf}
    StrCpy $0 ""
    !insertmacro DeckAddLeft $0 "uninstall.exe"
    !insertmacro DeckAddLeft $0 "${DECK_APP}"
    !insertmacro DeckAddLeft $0 "${DECK_CLI}"
    !insertmacro DeckAddLeft $0 "${DECK_ANY_ASIDE}"
    !insertmacro DeckAddLeft $0 "${DECK_CONPTY}"
    !insertmacro DeckAddLeft $0 "${DECK_CONSOLE}"
    !insertmacro DeckAddLeft $0 "${DECK_CONSOLE_LICENSE}"
    ${If} $0 != ""
      StrCpy $0 "del /q$0 & "
    ${EndIf}
    !insertmacro DeckCleanUpCommand $1 $3 $5 $2 $0
    ${If} $1 != ""
      WriteRegStr HKCU "${DECK_RUNONCE}" "${DECK_RUNONCE_VALUE}" $1
    ${Else}
      ; The folder was moved to such a place after the installation.
      DeleteRegValue HKCU "${DECK_RUNONCE}" "${DECK_RUNONCE_VALUE}"
      StrCpy $DeckSay "$DeckSay$\n$\nSome of its files are still in use and stay in $INSTDIR. Delete that folder yourself after you sign in the next time."
    ${EndIf}
  ${EndIf}
  ${If} $DeckSay != ""
    ${If} ${Silent}
      !insertmacro WriteErrorToConsole "${PRODUCTNAME} is uninstalled.$DeckSay$\n"
    ${ElseIf} $PassiveMode <> 1
      MessageBox MB_OK|MB_ICONEXCLAMATION "${PRODUCTNAME} is uninstalled.$DeckSay"
    ${EndIf}
  ${EndIf}
  Pop $5
  Pop $4
  Pop $3
  Pop $2
  Pop $1
  Pop $0
!macroend
