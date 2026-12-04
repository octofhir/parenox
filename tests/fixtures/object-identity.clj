(ns identity-probe (:require [clojure.spec.alpha :as s] [clojure.string :as str]))
(defn nil-matches {:t/sig '[:-> #{true}]} [] (identical? nil nil))
(defn nil-differs {:t/sig '[:-> #{false}]} [] (identical? :key nil))
(defn keyword-matches {:t/sig '[:-> #{true}]} [] (identical? ::key ::key))
(defn keyword-differs {:t/sig '[:-> #{false}]} [] (identical? :key :other))
(defn string-matches {:t/sig '[:-> #{true}]} [] (identical? "text" "text"))
(defn boolean-matches {:t/sig '[:-> #{true}]} [] (identical? true true))
(defn applied {:t/sig '[:-> #{true}]} [] (apply identical? [nil nil]))
(defn upper {:t/sig '[(s/nilable string?) :-> string?]} [value]
  (if (identical? nil value) "" (str/upper-case value)))
(defn keyword-branch {:t/sig '[t/any :-> #{:tag}]} [value]
  (if (identical? :tag value) value :tag))
(defn copied-string {:t/sig '[:-> boolean?]} [] (identical? "text" (str "te" "xt")))
(defn separately-boxed {:t/sig '[:-> boolean?]} []
  (let [value (long 2000)] (identical? value value)))
