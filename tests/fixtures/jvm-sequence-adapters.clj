(ns jvm-sequence-adapters
  (:require [clojure.spec.alpha :as s])
  (:import [java.util Collections Iterator]
           [java.util.jar JarFile]))

(defn from-iterator
  {:t/sig '[Iterator :-> (s/nilable (s/coll-of t/any :kind seq?))]}
  [input]
  (iterator-seq input))

(defn from-enumeration
  {:t/sig '[:-> (s/nilable (s/coll-of t/any :kind seq?))]}
  []
  (enumeration-seq (Collections/enumeration (Collections/singletonList "item"))))

(defn nullable-iterator
  {:t/sig '[(s/nilable Iterator) :-> t/any]}
  [input]
  (iterator-seq input))

(defn wrong-enumeration
  {:t/sig '[:-> t/any]}
  []
  (enumeration-seq "not an enumeration"))

(defn nil-enumeration
  {:t/sig '[:-> t/any]}
  []
  (enumeration-seq nil))

(defn unproven-enumeration [input]
  (enumeration-seq input))

(defn guarded-iterator
  {:t/sig '[(s/nilable Iterator) :-> (s/nilable (s/coll-of t/any :kind seq?))]}
  [input]
  (when (some? input)
    (apply iterator-seq [input])))

(defn from-jar [^String path]
  (let [jar (JarFile. path)]
    (try
      (vec (enumeration-seq (.entries jar)))
      (finally (.close jar)))))

(defn from-overridable-jar [^JarFile jar]
  (enumeration-seq (.entries jar)))
