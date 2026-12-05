use super::*;
use gpui_kit::{
    App, AvailableSpace, Bounds, Element, ElementId, Entity, GlobalElementId, InspectorElementId,
    LayoutId, Render, Size, StyleRefinement, Subscription, WeakEntity,
};

pub(crate) struct ChatMessagesView {
    parent: WeakEntity<MultibotView>,
    _parent_subscription: Subscription,
}

impl ChatMessagesView {
    pub(crate) fn new(parent: Entity<MultibotView>, cx: &mut Context<Self>) -> Self {
        // Access tracking subscribes the window, not the cached child, to parent changes.
        let subscription = cx.observe(&parent, |_, _, cx| cx.notify());
        Self {
            parent: parent.downgrade(),
            _parent_subscription: subscription,
        }
    }
}

impl Render for ChatMessagesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
    footer: Option<AnyElement>,
    parent: WeakEntity<MultibotView>,
}

impl ChatMessagesPane {
    pub(super) fn new(
        messages: Entity<ChatMessagesView>,
        footer: Option<AnyElement>,
        parent: WeakEntity<MultibotView>,
    ) -> Self {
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
                .id(("chat-messages-footer", usize::from(footer.is_some())))
                .size_full()
                .child(messages.cached(style))
                .into_any_element(),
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
        let _ = self.parent.update(cx, |parent, _| {
            parent.chat_state.messages_footer_height = height;
        });
        self.messages.prepaint(window, cx);
        footer.and_then(|mut footer| {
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
