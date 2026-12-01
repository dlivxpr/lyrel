export declare const SITE_ORIGIN: string;
export declare const SITE_BASE: string;
export declare function siteUrl(path?: string): string;
export declare function absoluteUrl(path?: string): string;
export declare const SECTIONS: {
  id: string;
  dir: string;
  icon: string;
  label: string;
  en: string;
  prefixes: string[];
}[];
export declare const GUIDE_GROUPS: { dir: string; label: string; en: string }[];
export declare const LEGACY_LINK_REDIRECTS: { from: string; to: string }[];
export declare const INTERNAL_ROUTE_PREFIXES: string[];
