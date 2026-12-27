# On macOS the menu bar follows the active frame: wxFrame::OnActivate installs the bar of the frame
# or, for a frame without one, the bar of the application's top window. If that has none either
# (the application only has a common bar, wxMenuBar::MacSetCommonMenuBar) nothing is installed, and
# the bar of the frame that was active before stays: its accelerators go on working on that frame
# while the user types in another one. wxApp::OnIdle installs the common bar only when no bar at
# all is installed. This patch makes a frame without a menu bar of its own install the common bar,
# when there is one; without a common bar nothing changes.
#
# Applied to the wxWidgets sources before they are configured, in place and once (the mark is its
# comment). A version of wxWidgets where the text to replace is not found stops the build with a
# message, never a silent half patch.
#
#   wxd_patch_osx_common_menubar(<wxWidgets source dir>)

function(wxd_patch_osx_common_menubar wx_dir)
    set(file "${wx_dir}/src/osx/carbon/frame.cpp")
    if(NOT EXISTS "${file}")
        return()
    endif()
    file(READ "${file}" text)
    string(FIND "${text}" "wxDragon: common menu bar" done)
    if(NOT done EQUAL -1)
        return()
    endif()
    set(old [=[            m_frameMenuBar->MacInstallMenuBar();
        }
        else
        {
            wxFrame *tlf]=])
    set(new [=[            m_frameMenuBar->MacInstallMenuBar();
        }
        else if (wxMenuBar::MacGetCommonMenuBar() != nullptr)
        {
            // wxDragon: common menu bar, for a frame without its own.
            wxMenuBar::MacGetCommonMenuBar()->MacInstallMenuBar();
        }
        else
        {
            wxFrame *tlf]=])
    string(FIND "${text}" "${old}" found)
    if(found EQUAL -1)
        message(FATAL_ERROR "wxDragon: wxFrame::OnActivate in src/osx/carbon/frame.cpp is not the expected one: the patch (cmake/patch_osx_common_menubar.cmake) needs to be looked at")
    endif()
    string(REPLACE "${old}" "${new}" text "${text}")
    file(WRITE "${file}" "${text}")
    message(STATUS "wxDragon: patched wxFrame::OnActivate to install the common menu bar")
endfunction()
