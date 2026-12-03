(ns lazy-keep
  (:require [clojure.spec.alpha :as s]
            [clojure.string :as string]))

;; The filtering step from clojure-lsp.settings/parse-source-paths.
(defn normalized-paths
  {:t/sig '[(s/coll-of t/any :kind vector?) :-> (s/coll-of string? :kind seq?)]}
  [paths]
  (->> paths
       (keep #(when (string? %)
                (if (string/starts-with? % ":")
                  (subs % 1)
                  %)))))
