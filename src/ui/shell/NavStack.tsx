import { type Accessor, type JSX, type StyleProp, type ViewStyle } from "nsh";
import {
  createNavStack,
  NavPage as BaseNavPage,
  NavStack as BaseNavStack,
  type NavStackChangeEvent,
  type NavStackState,
} from "nsh/base";

export { createNavStack, type NavStackChangeEvent, type NavStackState };

/** Props for the styled [`NavStack`] wrapper around `nsh/base` `NavStack`. */
export interface NavStackProps<R> {
  /** Stack route state returned by [`createNavStack`]. */
  state: NavStackState<R>;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes for the stack container. */
  class?: string;
  /** Optional inline style for the stack container. */
  style?: StyleProp<ViewStyle>;
  /** Page renderer returning a [`NavPage`] or content view. */
  children: (route: R, index: Accessor<number>) => JSX.Element;
  /** Fired whenever the stack routes change. */
  onChange?: (event: NavStackChangeEvent<R>) => void;
}

/** Props for the styled [`NavPage`] wrapper around `nsh/base` `NavPage`. */
export interface NavPageProps {
  /** Optional stable test identifier. */
  testID?: string;
  /** Page title shown in native navigation bars. */
  title?: string;
  /** Header bar shown on desktop/web (ignored on native mobile which uses system headers). */
  header?: JSX.Element;
  /** Optional leading item inside native iOS/Android header. */
  headerLeft?: JSX.Element;
  /** Optional trailing item inside native iOS/Android header. */
  headerRight?: JSX.Element;
  /** Optional custom title element inside native iOS/Android header. */
  headerTitle?: JSX.Element;
  /** Page content. */
  children?: JSX.Element;
}

/** Styled 1:1 wrapper around `nsh/base` `NavStack`. */
export function NavStack<R>(props: NavStackProps<R>): JSX.Element {
  return (
    <BaseNavStack
      testID={props.testID}
      state={props.state}
      class={`flex-1 bg-background ${props.class ?? ""}`}
      style={props.style}
      onChange={props.onChange}
    >
      {props.children}
    </BaseNavStack>
  );
}

/** Styled 1:1 wrapper around `nsh/base` `NavPage`. */
export function NavPage(props: NavPageProps): JSX.Element {
  return (
    <BaseNavPage
      testID={props.testID}
      title={props.title}
      header={props.header}
      headerLeft={props.headerLeft}
      headerRight={props.headerRight}
      headerTitle={props.headerTitle}
      headerClass="bg-sidebar text-sidebar-foreground"
    >
      {props.children}
    </BaseNavPage>
  );
}
