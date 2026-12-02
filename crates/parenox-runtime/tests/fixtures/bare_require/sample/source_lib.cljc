(ns sample.source-lib
  "Portable examples. This text is not code: (prn :unexpected).
  The namespace still loads only once.")

(prn :source-loaded)
(defn step [x] (inc x))
(defmacro another [x] (clojure.core/list 'clojure.core/inc x))
