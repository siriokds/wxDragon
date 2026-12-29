// macOS: the folder and file choosers (wxDirDialog, wxFileDialog) shown the
// way the system shows them, as a sheet on their parent window, while
// ShowModal stays blocking.
//
// wxWidgets 3.3.4 (and master at the time of writing) runs NSOpenPanel and
// NSSavePanel with -runModal in ShowModal: a free-standing window that pops up
// with no animation, unlike every Mac app, where the panel slides down from
// the parent's title bar. Here the panel is started with ShowWindowModal
// (-beginSheetModalForWindow:) and then waited for with -runModalForWindow: on
// the sheet itself, the classic Cocoa pattern for an application-modal sheet:
// the rest of the application stays blocked exactly as with -runModal, and the
// caller still gets OK or Cancel back as the return value.

#import <AppKit/AppKit.h>
#include <wx/wx.h>
#include <wx/dirdlg.h>
#include <wx/filedlg.h>
#include <wx/modalhook.h>
#include <wx/nonownedwnd.h>
#include <wx/evtloop.h>

namespace {

// Ends the modal wait when the sheet's completion handler has run
// (wxDirDialog/wxFileDialog::ModalFinishedCallback sends this event).
//
// The event stops here, with no Skip(): a skipped one is passed on to the
// dialog's parent (wxDialogBase::SendWindowModalDialogEvent), and wxFileDialog
// has already detached itself from it (UnsubclassWin): GetParent() is null and
// the program crashes.
class SheetWaiter : public wxEvtHandler {
public:
    bool finished = false;
    void OnClosed(wxWindowModalDialogEvent& WXUNUSED(event))
    {
        finished = true;
        [NSApp stopModal];
    }
};

// The wait can end with the sheet still up (someone else's -abortModal, e.g. an
// outer modal loop told to exit). The caller destroys the dialog as soon as it
// gets its answer, and the sheet's completion handler would then run on freed
// memory: cancel the sheet and wait for the handler first. The limit is only a
// belt against a panel that never answers.
void CloseUnfinishedSheet(NSWindow* host, const SheetWaiter& waiter)
{
    const CFTimeInterval kLimit = 10.0;
    const CFAbsoluteTime start = CFAbsoluteTimeGetCurrent();
    if (NSWindow* sheet = host.attachedSheet)
        [host endSheet:sheet returnCode:NSModalResponseCancel];
    while (!waiter.finished && CFAbsoluteTimeGetCurrent() - start < kLimit) {
        [[NSRunLoop currentRunLoop] runMode:NSModalPanelRunLoopMode
                                 beforeDate:[NSDate dateWithTimeIntervalSinceNow:0.05]];
    }
}

} // namespace

// Shows `dialog` as an application-modal sheet when it is a folder or file
// chooser with a visible parent window that has no sheet already. Returns
// false (nothing shown) otherwise, and the caller falls back to ShowModal.
bool
wxd_osx_ShowPanelAsSheet(wxDialog* dialog, int* result)
{
    if (!dialog || !result)
        return false;
    if (!wxDynamicCast(dialog, wxDirDialog) && !wxDynamicCast(dialog, wxFileDialog))
        return false;
    wxWindow* parent = dialog->GetParent();
    if (!parent)
        return false;
    wxNonOwnedWindow* top = dynamic_cast<wxNonOwnedWindow*>(wxGetTopLevelParent(parent));
    if (!top || !top->IsShown())
        return false;
    NSWindow* host = top->GetWXWindow();
    if (!host || !host.isVisible || host.isMiniaturized || host.attachedSheet)
        return false;

    // Same steps as wxDirDialog::ShowModal: the modal hook (App::set_modal_handler
    // relies on it), no idle events while the panel is up, and wx's own stack of
    // modal dialogs (a dialog under this one stops answering meanwhile).
    const int hookResult = wxModalDialogHook::CallEnter(dialog);
    if (hookResult != wxID_NONE) {
        *result = hookResult;
        return true;
    }
    wxModalDialogHookExitGuard hookExit(dialog);
    wxCFEventLoopPauseIdleEvents pauseIdle;

    SheetWaiter waiter;
    dialog->Bind(wxEVT_WINDOW_MODAL_DIALOG_CLOSED, &SheetWaiter::OnClosed, &waiter);
    dialog->OSXBeginModalDialog();
    dialog->ShowWindowModal();
    NSWindow* sheet = host.attachedSheet;
    if (sheet && !waiter.finished)
        [NSApp runModalForWindow:sheet];
    if (!waiter.finished)
        CloseUnfinishedSheet(host, waiter);
    dialog->OSXEndModalDialog();
    dialog->Unbind(wxEVT_WINDOW_MODAL_DIALOG_CLOSED, &SheetWaiter::OnClosed, &waiter);

    *result = dialog->GetReturnCode();
    return true;
}
