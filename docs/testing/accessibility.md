# Accessibility checks

Part of the [Testing overview](../TESTING.md). Settings accessibility values, static text names and accessibility tree semantics.

## Settings accessibility values

The settings-row regression checks a theme name, a numeric value and an empty
value. macOS list options expose their name as static text, so each non-empty
value is included in that name. Linux retains the value description used by
AT-SPI, and Windows retains its separate name and value. The native macOS
check opens Settings and reads these row names through the accessibility tree;
it does not establish VoiceOver speech output. Control diagnostics retain the
field name alone, including on macOS. `settings_row_text_follows_each_platforms_reader`
builds a row the macOS, AT-SPI and UI Automation ways on any host, so each
platform's text keeps unit coverage off its own runner.
`settings_switches_expose_their_checked_state` gives a switch row its checked
state wherever the speech choice allows it (every platform but macOS) and no
other row one, keeps each row's value, and checks that the accessibility key
follows a switch's state. `settings_rows_report_their_place_among_all_rows`
hands the projection to AccessKit's consumer and reads each row's position
and set size as the AT-SPI and UIA adapters do, while browsing sections and
in a search.
`off_screen_settings_rows_stay_reachable_at_the_list_edges` checks that rows
scrolled out of the panel pass AccessKit's common filter with Focus and Click,
bounded as zero-height lines on the edge of the painted rows they left by, at
1x and 2x, and that a section scrolled out whole still has bounds.

## Static text names on every platform

`theme_picker_readout_is_spoken_on_every_platform` and
`settings_no_matches_is_spoken_on_every_platform` hand the modal projection to
AccessKit's consumer, as the platform adapters do, and read each node's name as
AT-SPI and UI Automation do: a label's from its value, any other node's from its
label. They check the theme picker's footer text (with the lowest colour's
number and the below-3:1 warning) and Settings' no-match line in English and
Spanish. They do not run Orca or Narrator.

## Accessibility tree semantics

These `kettle-ui` tests check the generated tree and the action routing, not
speech:

- `picker_selection_requests_only_highlight_and_choose_acts` models the
  requests AccessKit 0.25's adapters make when a screen reader selects,
  deselects, picks, focuses or presses a node: macOS `setAccessibilitySelected:`
  both ways and `AXPick`; AT-SPI `SelectChild`, `DeselectChild` and
  `DeselectSelectedChild`; UIA `Select`, `AddToSelection` and
  `RemoveFromSelection`; and the explicit `AXPress`, `DoAction` and `Invoke`.
  It runs them against each option of the palette, the layout picker and the
  SSH launcher's Save and Remove rows, with every option highlighted in turn.
  Each only highlights its option. Only a press on the Choose button acts, on
  the highlighted result. The button has no selected state, so no selection
  request reaches it, and a Choose button bound to another result acts on
  nothing.
- `settings_selection_requests_never_change_a_row` runs the same modelled
  requests against every Settings row, painted or scrolled out. Each only
  selects its row. Only a press on the selected row's Change button changes
  it, and a Change button queued for a row that is no longer selected changes
  nothing. `settings_accessibility_click_dispatches_configure_and_retry` checks
  that the Change button, not the row, reaches the global hotkey's configure
  and retry.
- `an_accessibility_selection_previews_its_theme_after_a_held_hover`: after
  the pointer leaves a theme's row before its preview is due, a screen
  reader's selection of another theme still previews it at once.
- `the_change_button_names_space_only_where_space_changes_the_row`: the
  Change button names Space as its key on a switch, a choice and a text row,
  and no key on a value row, which may be a number that Space leaves alone.
- `the_change_button_is_unavailable_while_a_chord_is_captured`: in the window
  projection the Change button is disabled and offers no press while a
  shortcut row captures a chord, and is available again afterwards.
- `an_unpainted_reset_leaves_the_value_control_to_change`: in a panel too
  narrow for the Reset chip, AccessKit's consumer hit test on the value control
  finds the Change button. Reset stays in the tree as a zero-width line at the
  control's left edge.
- `the_accessibility_key_follows_what_picker_rows_are_bound_to`: changing only
  an SSH host's target paints the same launcher row but changes its option ids
  and the accessibility key, so the tree is published again. A row's whole
  name counts too, and the key's source covers the other bound nodes.
- `quick_select_labels_are_bound_to_their_quick_selects_purpose`: a label of
  a plain quick select names nothing in a quick select for previews over the
  same text, and the other way round.
- `the_window_quick_select_tree_stays_valid_at_65536_targets` binds 65,536
  quick-select labels through the window projection and hands the tree to
  AccessKit's consumer. The list keeps its id and holds the 65,535 bound
  labels the projection numbers.
- `indexed_modal_lists_stop_short_of_the_next_kinds_ids`: a 70,000-row
  context menu and quick select keep 65,535 rows each in the tree, every id
  distinct, where row 65,535 of the menu would have taken the quick-select
  list's id.
- `quick_select_labels_offer_a_press_that_acts_on_their_target`: matching
  quick-select labels have a Click action that runs `act_hint`. Dimmed labels
  have none.
- `a_hovered_link_offers_a_press_that_opens_it`: the hovered link's node has
  a Click action that opens the link under the pointer through
  `open_pane_link`. Its status text has none.
- `picker_options_bind_to_their_result_not_their_fitted_label`: two layouts
  whose long names fit to one painted label keep separate ids and whole spoken
  names. After filtering, a Choose press queued for the one filtered out acts
  on nothing. SSH rows bind to the host or target they act on.
- `accessibility_requests_are_bound_to_their_targets`: after the layout
  picker is filtered from dev and ops to ops, the id published for dev names
  nothing while ops keeps its id. A quick-select label from an earlier session,
  or one over other text, names nothing, and neither does a link node once
  another link, or the same target painted elsewhere, is shown.
- `every_modal_surface_is_a_modal_dialog`: the palette, the theme, layout and
  SSH pickers, Settings and title editing each project one modal dialog.
- `the_tab_list_holds_only_tabs_beside_a_toolbar_of_the_strips_buttons`: the
  tab list's children are tabs only. New tab, the new-tab menu, an optional
  gear slot when populated, and the GNOME header's Find, main menu and window
  buttons sit in a "Tab bar controls" toolbar beside it, in screen order, in
  English and Spanish.
- `the_find_bar_has_one_named_status`: the find bar's count and status are one
  named polite status, in English and Spanish, bounded over both painted
  rects, and absent when the bar shows neither.

VoiceOver and Orca have not yet been run against these changes.
