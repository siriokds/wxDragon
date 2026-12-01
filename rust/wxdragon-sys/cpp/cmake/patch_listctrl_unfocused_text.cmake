# The generic wxListCtrl (report and virtual lists on macOS) draws the text of a selected row in a
# list without focus with a fixed black (`*wxBLACK` under __WXMAC__), whatever the appearance: in
# dark mode the row is black text on dark grey, hard to read. The Mac's own lists use the text
# colour there. This patch makes it the list's text colour (its foreground), so it follows light
# and dark like the rows that are not selected.
#
# Applied to the wxWidgets sources before they are configured, in place and once (the mark is its
# comment). A version of wxWidgets where the text to replace is not found stops the build with a
# message, never a silent half patch.
#
#   wxd_patch_listctrl_unfocused_text(<wxWidgets source dir>)

function(wxd_patch_listctrl_unfocused_text wx_dir)
    set(file "${wx_dir}/src/generic/listctrl.cpp")
    if(NOT EXISTS "${file}")
        return()
    endif()
    file(READ "${file}" text)
    string(FIND "${text}" "wxDragon: unfocused selection text" done)
    if(NOT done EQUAL -1)
        return()
    endif()
    set(old [=[        if ( hasFocus )
            colText = *wxWHITE;
        else
            colText = *wxBLACK;]=])
    set(new [=[        if ( hasFocus )
            colText = *wxWHITE;
        else
            // wxDragon: unfocused selection text, the list's text colour (readable in dark mode).
            colText = listctrl->GetForegroundColour();]=])
    string(FIND "${text}" "${old}" found)
    if(found EQUAL -1)
        message(FATAL_ERROR "wxDragon: this wxWidgets has no fixed black for the unfocused selection in src/generic/listctrl.cpp: the patch (cmake/patch_listctrl_unfocused_text.cmake) needs to be looked at")
    endif()
    string(REPLACE "${old}" "${new}" text "${text}")
    file(WRITE "${file}" "${text}")
    message(STATUS "wxDragon: patched the unfocused selection text of the generic wxListCtrl")
endfunction()
