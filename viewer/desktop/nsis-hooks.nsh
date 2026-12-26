; Hooks into the NSIS installer that the Tauri bundler writes (tauri.conf.json, bundle > windows >
; nsis > installerHooks).

; Register a candidate in modern Windows' Open With and Default Apps interfaces.
; Leave existing extension defaults and UserChoice intact, including during updates/uninstall.
!macro LAYLARK_REGISTER_EXTENSION EXT
  WriteRegStr SHCTX "Software\Classes\.${EXT}\OpenWithProgids" "LaylarkViewer.Layout" ""
  WriteRegStr SHCTX "Software\Laylark\Laylark Viewer\Capabilities\FileAssociations" ".${EXT}" "LaylarkViewer.Layout"
!macroend

!macro LAYLARK_UNREGISTER_EXTENSION EXT
  DeleteRegValue SHCTX "Software\Classes\.${EXT}\OpenWithProgids" "LaylarkViewer.Layout"
  DeleteRegKey /ifempty SHCTX "Software\Classes\.${EXT}\OpenWithProgids"
!macroend

!macro NSIS_HOOK_POSTINSTALL
  WriteRegStr SHCTX "Software\Classes\LaylarkViewer.Layout" "" "Laylark Layout or GDSII file"
  WriteRegStr SHCTX "Software\Classes\LaylarkViewer.Layout\DefaultIcon" "" '$\"$INSTDIR\${MAINBINARYNAME}.exe$\",0'
  WriteRegStr SHCTX "Software\Classes\LaylarkViewer.Layout\shell\open\command" "" '$\"$INSTDIR\${MAINBINARYNAME}.exe$\" $\"%1$\"'
  WriteRegStr SHCTX "Software\Classes\LaylarkViewer.Layout\Application" "ApplicationName" "Laylark Viewer"
  WriteRegStr SHCTX "Software\Laylark\Laylark Viewer\Capabilities" "ApplicationName" "Laylark Viewer"
  WriteRegStr SHCTX "Software\Laylark\Laylark Viewer\Capabilities" "ApplicationDescription" "View and inspect Laylark 0.2 layouts and GDSII files."
  WriteRegStr SHCTX "Software\Laylark\Laylark Viewer\Capabilities" "ApplicationIcon" '$\"$INSTDIR\${MAINBINARYNAME}.exe$\",0'
  WriteRegStr SHCTX "Software\RegisteredApplications" "Laylark Viewer" "Software\Laylark\Laylark Viewer\Capabilities"
  !insertmacro LAYLARK_REGISTER_EXTENSION "lyk"
  !insertmacro LAYLARK_REGISTER_EXTENSION "gds"
  !insertmacro LAYLARK_REGISTER_EXTENSION "gdsii"
  !insertmacro UPDATEFILEASSOC
!macroend

; Uninstalling leaves nothing behind; an update (/UPDATE) keeps the install location key for the
; installer that follows.
!macro NSIS_HOOK_POSTUNINSTALL
  !insertmacro LAYLARK_UNREGISTER_EXTENSION "lyk"
  !insertmacro LAYLARK_UNREGISTER_EXTENSION "gds"
  !insertmacro LAYLARK_UNREGISTER_EXTENSION "gdsii"
  DeleteRegValue SHCTX "Software\RegisteredApplications" "Laylark Viewer"
  DeleteRegKey SHCTX "Software\Classes\LaylarkViewer.Layout"
  DeleteRegKey SHCTX "Software\Laylark\Laylark Viewer\Capabilities"
  !insertmacro UPDATEFILEASSOC
  ${If} $UpdateMode <> 1
    DeleteRegKey SHCTX "${MANUPRODUCTKEY}"
    DeleteRegKey /ifempty SHCTX "${MANUKEY}"
  ${EndIf}
!macroend
