(ns guarded-or
  (:require [clojure.spec.alpha :as s]
            [clojure.string :as string]))

(defn chosen-lib [chosen-refer chosen-alias chosen-ns js-require]
  (let [chosen-ns (if js-require chosen-ns (symbol chosen-ns))
        chosen-alias-or-ns (when-not chosen-refer (or chosen-alias chosen-ns))]
    (cond
      chosen-refer :refer
      chosen-alias (symbol chosen-alias-or-ns)
      :else :none)))

(defn prefix?
  {:t/sig '[(s/nilable boolean?) (s/nilable string?) symbol? :-> boolean?]}
  [enabled primary fallback]
  (let [choice (when enabled (or primary fallback))]
    (if primary
      (if enabled
        (string/starts-with? choice "pre")
        false)
      false)))

(defn missing-gate
  {:t/sig '[(s/nilable boolean?) (s/nilable string?) symbol? :-> t/any]}
  [gate primary fallback]
  (let [choice (when-not gate (or primary fallback))]
    (when primary (symbol choice))))
