use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{AlertDialog, ApplicationWindow, Box, Button, Label, Notebook, Orientation};
use vte4::Terminal;

use crate::config::Config;
use crate::strings as s;

use super::leaf::build_leaf;
use super::pane::{close_leaf, leaf_contains, Pane};
use super::process::has_foreground_process;
use super::regexes::MatchRegexes;

/// Information needed to manipulate a single tab's pane tree.
pub struct TabState {
    pub container: Box,
    pub pane: Rc<RefCell<Pane>>,
    /// Terminal used for tab title updates and the tab-close confirmation.
    pub primary_terminal: Terminal,
}

/// Create the first leaf and wrap it in a stable container Box.
pub fn build_initial_pane(
    config: &Config,
    regexes: &MatchRegexes,
) -> (Box, Rc<RefCell<Pane>>, Terminal) {
    let leaf = build_leaf(config, regexes);
    let terminal = leaf.terminal.clone();
    let pane = Rc::new(RefCell::new(Pane::Leaf(leaf)));
    let container = Box::new(Orientation::Vertical, 0);
    let widget = pane.borrow().widget();
    container.append(&widget);
    (container, pane, terminal)
}

/// Recursively find the first descendant widget of type `T` in a subtree.
fn find_descendant<T: gtk4::glib::object::IsA<gtk4::Widget> + Clone>(
    widget: &gtk4::Widget,
) -> Option<T> {
    if let Some(found) = widget.downcast_ref::<T>() {
        return Some(found.clone());
    }
    let mut child = widget.first_child();
    while let Some(c) = child {
        if let Some(found) = find_descendant::<T>(&c) {
            return Some(found);
        }
        child = c.next_sibling();
    }
    None
}

/// Recursively find a VTE terminal widget in a widget subtree.
pub fn find_terminal_in_widget(widget: &gtk4::Widget) -> Option<Terminal> {
    find_descendant::<Terminal>(widget)
}

/// Find the VTE terminal widget in the current notebook tab.
#[allow(dead_code)]
pub fn get_current_terminal(notebook: &Notebook) -> Option<Terminal> {
    let page = notebook.nth_page(Some(notebook.current_page()?))?;
    find_terminal_in_widget(&page)
}

/// Create a close button with icon for a tab.
pub fn create_close_button_with_confirmation(
    notebook: &Notebook,
    page_widget: &Box,
    terminal: &Terminal,
    window: &ApplicationWindow,
) -> Button {
    let close_button = Button::builder()
        .icon_name("window-close-symbolic")
        .has_frame(false)
        .build();

    let notebook_clone = notebook.clone();
    let page_widget_clone = page_widget.clone();
    let terminal_clone = terminal.clone();
    let window_clone = window.clone();

    close_button.connect_clicked(move |_| {
        let Some(program_name) = has_foreground_process(&terminal_clone) else {
            close_tab(&notebook_clone, &page_widget_clone);
            return;
        };
        let dialog = AlertDialog::builder()
            .modal(true)
            .message(s::DIALOG_CLOSE_TAB_TITLE)
            .detail(s::format_close_tab_message(&program_name))
            .buttons([s::BUTTON_CANCEL, s::BUTTON_CLOSE])
            .cancel_button(0)
            .default_button(0)
            .build();

        let notebook_for_dialog = notebook_clone.clone();
        let page_widget_for_dialog = page_widget_clone.clone();

        dialog.choose(
            Some(&window_clone),
            None::<&gtk4::gio::Cancellable>,
            move |response| {
                if response.ok() == Some(1) {
                    close_tab(&notebook_for_dialog, &page_widget_for_dialog);
                }
            },
        );
    });

    close_button
}

/// Close a tab and handle cleanup.
pub fn close_tab(notebook: &Notebook, page_widget: &Box) {
    for i in 0..notebook.n_pages() {
        let Some(page) = notebook.nth_page(Some(i)) else {
            continue;
        };
        if page != *page_widget {
            continue;
        }
        notebook.remove_page(Some(i));
        if notebook.n_pages() == 0 {
            std::process::exit(0);
        }
        notebook.set_show_tabs(notebook.n_pages() > 1);
        if let Some(current) = notebook.current_page()
            && let Some(page) = notebook.nth_page(Some(current))
            && let Some(terminal) = find_terminal_in_widget(&page)
        {
            terminal.grab_focus();
        }
        return;
    }
}

/// Set up dynamic tab title updates based on terminal window title.
pub fn setup_tab_title_update(
    terminal: &Terminal,
    notebook: &Notebook,
    page_widget: &Box,
    window: &ApplicationWindow,
) {
    let notebook_clone = notebook.clone();
    let page_widget_clone = page_widget.clone();
    let window_clone = window.clone();

    terminal.connect_notify_local(Some("window-title"), move |terminal, _pspec| {
        let Some(title) = terminal.property::<Option<String>>("window-title") else {
            return;
        };
        for i in 0..notebook_clone.n_pages() {
            let Some(page) = notebook_clone.nth_page(Some(i)) else {
                continue;
            };
            if page != page_widget_clone {
                continue;
            }
            if let Some(tab_box) = notebook_clone
                .tab_label(&page_widget_clone)
                .and_then(|w| w.downcast::<Box>().ok())
                && let Some(label) = find_descendant::<Label>(tab_box.upcast_ref::<gtk4::Widget>())
            {
                label.set_text(&title);
            }
            if Some(i) == notebook_clone.current_page() {
                window_clone.set_title(Some(&format!("NTerm - {}", title)));
            }
            break;
        }
    });
}

/// Shared handling of a `close_leaf` result: refocus, update tab state,
/// close the tab if the pane tree is gone, then refresh the UI.
fn handle_close_leaf_result(
    result: Result<Option<Terminal>, ()>,
    notebook: &Notebook,
    tabs: &Rc<RefCell<Vec<TabState>>>,
    container: &Box,
    focused: Option<&Rc<RefCell<Option<Terminal>>>>,
    refresh: &Rc<dyn Fn()>,
) {
    match result {
        Ok(Some(new_focus)) => {
            super::leaf::deferred_grab_focus(&new_focus);
            if let Some(focused) = focused {
                *focused.borrow_mut() = Some(new_focus.clone());
            }
            let mut tabs_mut = tabs.borrow_mut();
            if let Some(pos) = tabs_mut.iter().position(|t| t.container == *container) {
                tabs_mut[pos].primary_terminal = new_focus;
            }
        }
        Ok(None) => {
            tabs.borrow_mut().retain(|t| t.container != *container);
            close_tab(notebook, container);
        }
        Err(()) => {}
    }
    refresh();
}

pub fn do_close_pane_inner(
    notebook: &Notebook,
    tabs: &Rc<RefCell<Vec<TabState>>>,
    container: &Box,
    pane: &Rc<RefCell<Pane>>,
    focused: &Rc<RefCell<Option<Terminal>>>,
    refresh: &Rc<dyn Fn()>,
) {
    let Some(focus) = focused.borrow().clone() else {
        return;
    };
    let result = close_leaf(pane, container, &focus);
    handle_close_leaf_result(result, notebook, tabs, container, Some(focused), refresh);
}

/// Handle a child_exited: close the leaf and collapse or close the tab.
pub fn handle_leaf_exit(
    tabs: &Rc<RefCell<Vec<TabState>>>,
    notebook: &Notebook,
    container: &Box,
    terminal: &Terminal,
    refresh: &Rc<dyn Fn()>,
) {
    let pane = {
        let tb = tabs.borrow();
        let Some(t) = tb.iter().find(|t| t.container == *container) else {
            return;
        };
        t.pane.clone()
    };
    if !leaf_contains(&pane, terminal) {
        return;
    }
    // PTY is already closed by the time child_exited fires; nothing to do.
    let result = close_leaf(&pane, container, terminal);
    handle_close_leaf_result(result, notebook, tabs, container, None, refresh);
}
