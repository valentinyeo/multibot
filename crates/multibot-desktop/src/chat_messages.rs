use super::*;
use gpui_kit::{
    App, AvailableSpace, Bounds, Element, ElementId, Entity, GlobalElementId, InspectorElementId,
    LayoutId, Render, Size, StyleRefinement, Subscription, WeakEntity,
};

pub(crate) struct ChatMessagesView {
    parent: WeakEntity<MultibotView>,
    render_serial: u64,
    _parent_subscription: Subscription,
}

impl ChatMessagesView {
    pub(crate) fn new(parent: Entity<MultibotView>, cx: &mut Context<Self>) -> Self {
        // Access tracking subscribes the window, not the cached child, to parent changes.
        let subscription = cx.observe(&parent, |_, _, cx| cx.notify());
        Self {
            parent: parent.downgrade(),
            render_serial: 0,
            _parent_subscription: subscription,
        }
    }
}

impl Render for ChatMessagesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_serial = self.render_serial.wrapping_add(1);
        self.parent
            .update(cx, |parent, cx| {
                #[cfg(test)]
                {
                    parent.chat_state.messages_render_count += 1;
                }
                parent.render_chat_messages(cx).into_any_element()
            })
            .unwrap_or_else(|_| div().into_any_element())
    }
}

// The footer keeps its existing place in the scroll content, but is drawn outside the
// cache so its busy-dot entity is not a descendant that invalidates the messages.
pub(super) struct ChatMessagesPane {
    messages: AnyElement,
    messages_entity: Entity<ChatMessagesView>,
    footer: Option<AnyElement>,
    parent: WeakEntity<MultibotView>,
}

impl ChatMessagesPane {
    pub(super) fn new(
        messages: Entity<ChatMessagesView>,
        footer: Option<AnyElement>,
        parent: WeakEntity<MultibotView>,
    ) -> Self {
        let messages_entity = messages.clone();
        let mut style = StyleRefinement {
            flex_grow: Some(1.0),
            flex_shrink: Some(1.0),
            ..Default::default()
        };
        style.size.width = Some(gpui_kit::relative(1.0).into());
        style.size.height = Some(gpui_kit::relative(1.0).into());
        style.min_size.height = Some(px(0.0).into());
        Self {
            messages: v_flex()
                // Permanent id: keying it on footer presence gave chat-scroll a new
                // ancestor ElementId on every turn start/end, dropping its scroll state.
                .id("chat-messages-pane")
                .size_full()
                .child(messages.cached(style))
                .into_any_element(),
            messages_entity,
            footer,
            parent,
        }
    }
}

impl Element for ChatMessagesPane {
    type RequestLayoutState = ();
    type PrepaintState = Option<AnyElement>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.messages.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let mut footer = self.footer.take();
        let height = footer.as_mut().map(|footer| {
            footer
                .layout_as_root(
                    Size {
                        width: AvailableSpace::Definite(
                            (bounds.size.width - px(32.0)).max(px(0.0)),
                        ),
                        height: AvailableSpace::MaxContent,
                    },
                    window,
                    cx,
                )
                .height
        });
        let (previous_height, height_changed) = self
            .parent
            .update(cx, |parent, _| {
                let previous = parent.chat_state.messages_footer_height;
                parent.chat_state.messages_footer_height = height;
                (previous, previous != height)
            })
            .unwrap_or((None, false));
        let render_serial = self.messages_entity.read(cx).render_serial;
        self.messages.prepaint(window, cx);
        let rendered = self.messages_entity.read(cx).render_serial != render_serial;
        if height_changed && !rendered {
            // The cached subtree still has the old spacer; invalidate it only on a
            // real footer height transition (never on typing or busy-dot ticks).
            self.messages_entity.update(cx, |_, cx| cx.notify());
        }
        footer.and_then(|mut footer| {
            if height.is_some() && previous_height.is_none() && !rendered {
                // No spacer was laid out yet, so the last scroll item is a message.
                return None;
            }
            let parent = self.parent.upgrade()?;
            let scroll = parent.read(cx).chat_state.scroll_handle.clone();
            let slot = scroll.bounds_for_item(scroll.children_count().checked_sub(1)?)?;
            footer.prepaint_at(slot.origin + scroll.offset(), window, cx);
            Some(footer)
        })
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        footer: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.messages.paint(window, cx);
        if let Some(footer) = footer {
            footer.paint(window, cx);
        }
    }
}
