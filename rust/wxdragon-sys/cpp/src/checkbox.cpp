#include <wx/wxprec.h>
#include <wx/wx.h>
#include "../include/wxdragon.h"
#include <wx/checkbox.h>

// The other wxCheckBox functions are generated from cpp/spec/checkbox.wxd.

extern "C" {

// Get the state of a three-state wxCheckBox (wxCheckBoxState as int).
WXD_EXPORTED int
wxd_CheckBox_Get3StateValue(wxd_CheckBox_t* checkBox)
{
    wxCheckBox* ctrl = (wxCheckBox*)checkBox;
    if (!ctrl) {
        return 0;
    }
    return static_cast<int>(ctrl->Get3StateValue());
}

// Set the state of a three-state wxCheckBox (wxCheckBoxState as int).
WXD_EXPORTED void
wxd_CheckBox_Set3StateValue(wxd_CheckBox_t* checkBox, int state)
{
    wxCheckBox* ctrl = (wxCheckBox*)checkBox;
    if (ctrl && state >= 0 && state <= 2) {
        ctrl->Set3StateValue(static_cast<wxCheckBoxState>(state));
    }
}

} // extern "C"
