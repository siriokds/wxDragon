#ifndef WXD_CHECKBOX_H
#define WXD_CHECKBOX_H

#include "../wxd_types.h"

// The other wxCheckBox functions are generated from cpp/spec/checkbox.wxd.

// Three-state checkboxes (wxCHK_3STATE): 0 unchecked, 1 checked,
// 2 undetermined (wxCheckBoxState).
WXD_EXPORTED int
wxd_CheckBox_Get3StateValue(wxd_CheckBox_t* checkBox);
WXD_EXPORTED void
wxd_CheckBox_Set3StateValue(wxd_CheckBox_t* checkBox, int state);

#endif // WXD_CHECKBOX_H
