(ns jvm-regex-text
  (:require [clojure.spec.alpha :as s]
            [clojure.string :as string]))

;; The conform-uri-scheme call in Clojure LSP with a CharSequence operand.
(defn conform-uri-scheme [uri]
  (if-let [[_ scheme slashes] (re-matches #"([a-z:]+)(/+.*?).*" (StringBuilder. ^String uri))]
    (string/replace uri (str scheme slashes) (str scheme "///"))
    uri))

(defn capture-groups
  {:t/sig '[:-> (s/nilable (s/tuple string? string? (s/nilable string?)))]}
  []
  (re-find #"(a)(b)?" (StringBuffer. "a")))

(defn string-or-buffer [buffer?]
  (re-matches #"a" (if buffer? (StringBuilder. "a") "a")))

(defn nil-text [] (re-matches #"a" nil))

(defn not-text [] (re-find #"a" 7))
